// Standalone Windows regression. Compile instead of codec.cpp with its Media
// Foundation libraries. No device, window, real media or test clock required.
#include "codec.cpp"
#include <cstdio>

namespace {
struct Events final : Microsoft::WRL::RuntimeClass<
    Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>, IMFMediaEventGenerator> {
    ComPtr<IMFMediaEventQueue> queue;
    HANDLE delivered = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    unsigned polls{}, subscriptions{};
    bool delayed{};
    HRESULT status = S_OK;
    HANDLE released{};
    ~Events() {
        if (delivered) CloseHandle(delivered);
        if (released) SetEvent(released);
    }

    STDMETHOD(GetEvent)(DWORD flags, IMFMediaEvent **event) override {
        ++polls;
        return queue->GetEvent(flags, event);
    }
    STDMETHOD(BeginGetEvent)(IMFAsyncCallback *cb, IUnknown *state) override {
        ++subscriptions;
        auto hr = queue->BeginGetEvent(cb, state);
        if (FAILED(hr) || delayed) return hr;
        return QueueEvent(METransformNeedInput, GUID_NULL, status, nullptr);
    }
    STDMETHOD(EndGetEvent)(IMFAsyncResult *result, IMFMediaEvent **event) override {
        auto hr = queue->EndGetEvent(result, event);
        SetEvent(delivered);
        return hr;
    }
    STDMETHOD(QueueEvent)(MediaEventType type, REFGUID ext, HRESULT hr,
                          const PROPVARIANT *data) override {
        return queue->QueueEventParamVar(type, ext, hr, data);
    }
};

ComPtr<Events> source() {
    auto events = Microsoft::WRL::Make<Events>();
    require(events && events->delivered);
    check(MFCreateEventQueue(&events->queue));
    return events;
}

// Padded, unaligned input and output, including every possible even tail.
// Check the masked input's exact BT.601 luma and each 2x2 chroma average.
void checkPixels() {
    for (uint32_t w = 2; w <= 34; w += 2) {
        constexpr uint32_t h = 6;
        uint32_t pitch = w * 4 + 7;
        Bytes input(1 + h * pitch), output(2 + w * h * 3 / 2, 0x55);
        for (size_t i = 0; i < input.size(); ++i)
            input[i] = uint8_t((i * 83) ^ (i >> 2));
        auto src = input.data() + 1;
        auto y = output.data() + 1;
        toNv12(src, pitch, y, w, h);
        require(output.front() == 0x55 && output.back() == 0x55);
        for (uint32_t row = 0; row < h; row += 2) {
            for (uint32_t x = 0; x < w; x += 2) {
                int b = 0, g = 0, r = 0;
                for (uint32_t i = 0; i < 4; ++i) {
                    auto p = src + (row + i/2) * pitch + (x + i%2) * 4;
                    b += p[0];
                    g += p[1];
                    r += p[2];
                    require(y[(row + i/2)*w + x + i%2] ==
                            16 + ((25*p[0] + 129*p[1] + 66*p[2] + 128) >> 8));
                }
                auto uv = y + w*h + (row/2)*w + x;
                require(uv[0] == 128 + ((112*b - 74*g - 38*r + 512) >> 10));
                require(uv[1] == 128 + ((112*r - 94*g - 18*b + 512) >> 10));
            }
        }
    }
    std::puts("Padded BGRA and NV12 match the scalar transform");
}


// Drop the last external reference to a generator that will never send
// another event. A callback retaining the source would keep both alive.
void checkFailureCleanup(bool timeout) {
    const auto start = GetTickCount64();
    std::unique_ptr<hhh_enc, decltype(&hhh_enc_free)> encoder(
        hhh_enc_new(320, 180, 30, 500000, 60), hhh_enc_free);
    require(encoder != nullptr);
    auto &codec = *encoder->encoder;
    auto sink = [](void *, const uint8_t *, size_t, int64_t, int64_t, int) { return 0; };
    // Real ProcessInput, synthetic fault on the first output event.
    if (codec.events) codec.pump(false, sink, nullptr);
    else codec.requests = 1;
    auto fault = source();
    auto released = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    require(released != nullptr);
    fault->released = released;
    fault->delayed = timeout;
    fault->status = E_FAIL;
    codec.events = fault;
    fault.Reset();
    const int error = hhh_enc_solid(encoder.get(), 0xd02020, 0, 0, 0, 33333, sink, nullptr);
    require(error == -1 && codec.abandoned);
    // The driver must already be retired when the error reaches Rust.
    // Panic unwinding or dropping the capture track must not enter it again.
    require(!codec.device && !codec.mft && !codec.events && codec.pending.empty());
    require(hhh_enc_finish(encoder.get(), sink, nullptr) == -1);
    encoder.reset();
    require(WaitForSingleObject(released, 1000) == WAIT_OBJECT_0);
    CloseHandle(released);
    const auto elapsed = GetTickCount64() - start;
    std::printf("encoder %s: error %d, released after %llu ms\n",
                timeout ? "timeout" : "event failure", error, elapsed);
    require(elapsed < 10000);
}

void expectFailure(Encoder &enc, HRESULT expected) {
    try {
        enc.pump(false, nullptr, nullptr);
    } catch (HRESULT hr) {
        require(hr == expected);
        return;
    }
    throw E_UNEXPECTED;
}
} // namespace

int main() try {
    checkPixels();
    Runtime runtime;
    checkFailureCleanup(true);
    checkFailureCleanup(false);
    auto ready = source();
    Encoder first;
    first.events = ready;
    // Empty input queues must arm one callback, rather than polling again.
    first.pump(false, nullptr, nullptr);
    require(first.requests == 1 && ready->polls == 1 && ready->subscriptions == 1);
    check(ready->queue->Shutdown());

    auto queued = source();
    check(queued->QueueEvent(METransformNeedInput, GUID_NULL, S_OK, nullptr));
    Encoder immediate;
    immediate.events = queued;
    immediate.pump(false, nullptr, nullptr);
    require(immediate.requests == 1 && queued->polls == 1 && !queued->subscriptions);
    check(queued->queue->Shutdown());

    auto fault = source();
    fault->status = E_ACCESSDENIED;
    Encoder second;
    second.events = fault;
    expectFailure(second, E_ACCESSDENIED);
    require(!second.requests);
    check(fault->queue->Shutdown());

    auto late = source();
    late->delayed = true;
    {
        Encoder third;
        third.events = late;
        expectFailure(third, HRESULT_FROM_WIN32(ERROR_TIMEOUT));
        require(!third.requests && third.abandoned);
        expectFailure(third, E_INVALIDARG);
        require(late->polls == 1 && late->subscriptions == 1);
    }
    // Even after the encoder is gone, the driver can finish that request.
    check(late->QueueEvent(METransformNeedInput, GUID_NULL, S_OK, nullptr));
    require(WaitForSingleObject(late->delivered, 2000) == WAIT_OBJECT_0);
    check(late->queue->Shutdown());
    std::puts("empty queue, ready queue, event error, timeout, retry refusal and late event passed");
    return 0;
} catch (HRESULT hr) {
    std::printf("codec event regression failed: 0x%08lx\n", static_cast<unsigned long>(hr));
    return 1;
}
