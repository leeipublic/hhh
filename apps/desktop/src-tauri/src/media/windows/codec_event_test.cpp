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
    ~Events() { if (delivered) CloseHandle(delivered); }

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
    Runtime runtime;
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
