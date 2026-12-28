// H.264 access units in memory. Media Foundation uses Annex B, the media
// store uses avcC and four-byte lengths. No file sink or audio source.
#define NOMINMAX
#include "codec.h"
#include <windows.h>
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <mftransform.h>
#include <wmcodecdsp.h>
#include <codecapi.h>
#include <wrl/client.h>
#include <wrl/implements.h>
#include <algorithm>
#ifdef _M_X64
#include <emmintrin.h>
#endif
#include <deque>
#include <memory>
#include <vector>

namespace {
using Microsoft::WRL::ComPtr;
using Bytes = std::vector<uint8_t>;
using Transform = ComPtr<IMFTransform>;
using Sample = ComPtr<IMFSample>;

void check(HRESULT hr) {
    if (FAILED(hr)) throw hr;
}
void require(bool valid) {
    if (!valid) throw E_INVALIDARG;
}

// Handles can move between worker threads. Keep the MTA alive independently
// of any apartment already owned by Tauri on the calling thread.
struct Runtime {
    CO_MTA_USAGE_COOKIE cookie{};
    Runtime() {
        check(CoIncrementMTAUsage(&cookie));
        HRESULT hr = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        if (FAILED(hr)) {
            CoDecrementMTAUsage(cookie);
            throw hr;
        }
    }
    ~Runtime() {
        MFShutdown();
        CoDecrementMTAUsage(cookie);
    }
};

struct Lock {
    ComPtr<IMFMediaBuffer> buffer;
    BYTE *data{};
    DWORD length{}, capacity{};
    explicit Lock(IMFSample *sample) {
        check(sample->ConvertToContiguousBuffer(&buffer));
        check(buffer->Lock(&data, &capacity, &length));
    }
    ~Lock() { buffer->Unlock(); }
};

Sample allocate(size_t size, DWORD alignment = 0) {
    require(size > 0 && size <= 64 * 1024 * 1024);
    Sample result;
    ComPtr<IMFMediaBuffer> buffer;
    check(MFCreateSample(&result));
    check(MFCreateAlignedMemoryBuffer(static_cast<DWORD>(size), alignment, &buffer));
    check(result->AddBuffer(buffer.Get()));
    return result;
}

void stamp(IMFSample *s, int64_t pts, int64_t duration) {
    require(pts >= 0 && pts <= INT64_MAX / 10 && duration > 0 && duration <= INT64_MAX / 10);
    check(s->SetSampleTime(pts * 10));
    check(s->SetSampleDuration(duration * 10));
}

HRESULT output(IMFTransform *mft, Sample &sample) {
    MFT_OUTPUT_STREAM_INFO info{};
    check(mft->GetOutputStreamInfo(0, &info));
    if (!(info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES))
        sample = allocate(info.cbSize, info.cbAlignment);
    MFT_OUTPUT_DATA_BUFFER data{};
    data.pSample = sample.Get();
    DWORD status{};
    auto hr = mft->ProcessOutput(0, 1, &data, &status);
    if (data.pEvents) data.pEvents->Release();
    if (!sample) sample.Attach(data.pSample);
    if (SUCCEEDED(hr)) require(sample.Get() != nullptr);
    return hr;
}

void setOption(IMFTransform *mft, REFGUID key, uint32_t value, bool boolean = false) {
    ComPtr<ICodecAPI> api;
    if (FAILED(mft->QueryInterface(IID_PPV_ARGS(&api)))) return;
    VARIANT v{};
    if (boolean) {
        v.vt = VT_BOOL;
        v.boolVal = value ? VARIANT_TRUE : VARIANT_FALSE;
    } else {
        v.vt = VT_UI4;
        v.ulVal = value;
    }
    // Optional driver hints. The emitted bitstream and timestamps are checked
    // even when a driver reports that it accepted these properties.
    api->SetValue(&key, &v);
}

ComPtr<IMFMediaType> video(REFGUID subtype, uint32_t w = 0, uint32_t h = 0, uint32_t fps = 0) {
    ComPtr<IMFMediaType> t;
    check(MFCreateMediaType(&t));
    check(t->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video));
    check(t->SetGUID(MF_MT_SUBTYPE, subtype));
    if (w) {
        check(MFSetAttributeSize(t.Get(), MF_MT_FRAME_SIZE, w, h));
        check(MFSetAttributeRatio(t.Get(), MF_MT_FRAME_RATE, fps, 1));
        check(MFSetAttributeRatio(t.Get(), MF_MT_PIXEL_ASPECT_RATIO, 1, 1));
        check(t->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive));
    }
    return t;
}

void begin(IMFTransform *t) {
    check(t->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0));
    check(t->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0));
}

uint8_t clip(int n) { return static_cast<uint8_t>(std::clamp(n, 0, 255)); }

#ifdef _M_X64
// Eight visible BGRA pixels at a time, using only the x64 SSE2 baseline.
// Pair blue and red so the multiply-add evaluates two terms per lane.
struct Channels {
    __m128i br, ga;

    static Channels load(const uint8_t *p) {
        auto v = _mm_loadu_si128(reinterpret_cast<const __m128i *>(p));
        return {_mm_and_si128(v, _mm_set1_epi16(255)), _mm_srli_epi16(v, 8)};
    }
    __m128i weighted(short b, short g, short r) const {
        return _mm_add_epi32(_mm_madd_epi16(br, _mm_setr_epi16(b,r,b,r,b,r,b,r)),
                             _mm_madd_epi16(ga, _mm_setr_epi16(g,0,g,0,g,0,g,0)));
    }
    static __m128i blocks(__m128i top, __m128i bottom) {
        auto v = _mm_add_epi16(top, bottom);
        return _mm_add_epi16(v, _mm_srli_si128(v, 4));
    }
    __m128i luma() const {
        return _mm_srli_epi32(_mm_add_epi32(weighted(25,129,66),
                                              _mm_set1_epi32(128 + 16 * 256)), 8);
    }
    static void store8(uint8_t *dst, __m128i first, __m128i second) {
        auto words = _mm_packs_epi32(first, second);
        _mm_storel_epi64(reinterpret_cast<__m128i *>(dst), _mm_packus_epi16(words, words));
    }
    static __m128i cells(__m128i a, __m128i b, __m128i c, __m128i d) {
        // Pick lanes 0 and 2 of both sums. Each represents a 2x2 cell.
        return _mm_castps_si128(_mm_shuffle_ps(_mm_castsi128_ps(blocks(a,b)),
                _mm_castsi128_ps(blocks(c,d)), _MM_SHUFFLE(2,0,2,0)));
    }
    static void write8(const uint8_t *src, size_t stride, uint8_t *y, uint32_t w, uint8_t *uv) {
        auto top = load(src), top2 = load(src + 16);
        auto bottom = load(src + stride), bottom2 = load(src + stride + 16);
        store8(y, top.luma(), top2.luma());
        store8(y + w, bottom.luma(), bottom2.luma());
        Channels sums{cells(top.br,bottom.br,top2.br,bottom2.br),
                      cells(top.ga,bottom.ga,top2.ga,bottom2.ga)};
        auto chroma = [](__m128i v) {
            return _mm_srli_epi32(_mm_add_epi32(v, _mm_set1_epi32(512 + 128 * 1024)), 10);
        };
        auto u = chroma(sums.weighted(112,-74,-38));
        auto v = chroma(sums.weighted(-18,-94,112));
        store8(uv, _mm_unpacklo_epi32(u,v), _mm_unpackhi_epi32(u,v));
    }
};

#endif

// BT.601 limited range. Subsample chroma after masking, averaging all four
// pixels in each cell. Only read the visible width of the caller's rows.
void toNv12(const uint8_t *bgra, size_t stride, uint8_t *y, uint32_t w, uint32_t h) {
    auto uv = y + w * h;
    for (uint32_t row = 0; row < h; row += 2) {
        uint32_t x = 0;
#ifdef _M_X64
        for (; x + 8 <= w; x += 8)
            Channels::write8(bgra + 4*x, stride, y + x, w, uv + x);
#endif
        for (; x < w; x += 2) {
            int b = 0, g = 0, r = 0;
            auto luma = [&](const uint8_t *p) {
                b += p[0]; g += p[1]; r += p[2];
                return uint8_t(16 + ((25 * p[0] + 129 * p[1] + 66 * p[2] + 128) >> 8));
            };
            auto p = bgra + x * 4;
            y[x] = luma(p);
            y[x + 1] = luma(p + 4);
            y[x + w] = luma(p + stride);
            y[x + w + 1] = luma(p + stride + 4);
            uv[x] = clip(128 + ((112 * b - 74 * g - 38 * r + 512) >> 10));
            uv[x + 1] = clip(128 + ((112 * r - 94 * g - 18 * b + 512) >> 10));
        }
        bgra += stride * 2;
        y += w * 2;
        uv += w;
    }
}

void fromNv12(const uint8_t *y, uint32_t stride, uint32_t rows, uint8_t *p,
              uint32_t w, uint32_t h) {
    auto uv = y + stride * rows;
    for (uint32_t row = 0; row < h; ++row) {
        for (uint32_t x = 0; x < w; x++) {
            int l = 298 * (y[x] - 16) + 128;
            int u = uv[x & ~1u] - 128, v = uv[x | 1u] - 128;
            *p++ = clip((l + 516 * u) >> 8);
            *p++ = clip((l - 100 * u - 208 * v) >> 8);
            *p++ = clip((l + 409 * v) >> 8);
            *p++ = 255;
        }
        y += stride;
        if (row & 1) uv += stride;
    }
}

void prefix(Bytes &v, size_t n, int bytes) {
    for (int i = bytes - 1; i >= 0; --i)
        v.push_back(uint8_t(n >> (i * 8)));
}

void appendNal(Bytes &v, const uint8_t *data, size_t len, size_t &pos, size_t bytes) {
    require(len - pos >= bytes);
    size_t n = 0;
    for (size_t i = 0; i < bytes; ++i) n = (n << 8) | data[pos++];
    require(n && n <= len - pos);
    v.insert(v.end(), {0, 0, 0, 1});
    v.insert(v.end(), data + pos, data + pos + n);
    pos += n;
}

struct Avc {
    Bytes sps, pps, config, frame;
    bool key{};
    void parse(const uint8_t *data, size_t n) {
        frame.clear();
        key = false;
        bool picture = false;
        size_t pos = 0;
        auto marker = [&]() {
            while (pos + 2 < n) {
                if (!data[pos] && !data[pos+1] && data[pos+2] == 1) return pos;
                ++pos;
            }
            return n;
        };
        for (size_t start = marker(); start < n; ) {
            pos = start + 3;
            auto first = data + pos;
            start = marker();
            auto last = data + start;
            while (last > first && last[-1] == 0) --last;
            require(last > first);
            uint8_t type = first[0] & 31;
            if (type == 7 || type == 8) {
                require(last - first <= 2048);
                auto &field = type == 7 ? sps : pps;
                if (!config.empty()) require(std::equal(field.begin(), field.end(), first, last));
                field.assign(first, last);
            } else if (type == 5 || type == 1) {
                picture = true;
                key |= type == 5;
                prefix(frame, last - first, 4);
                frame.insert(frame.end(), first, last);
            }
        }
        require(picture);
        if (config.empty()) {
            require(key && sps.size() >= 4 && !pps.empty() && sps.size()+pps.size()+11 <= 4096);
            config = {1, sps[1], sps[2], sps[3], 255, 225};
            prefix(config, sps.size(), 2);
            config.insert(config.end(), sps.begin(), sps.end());
            config.push_back(1);
            prefix(config, pps.size(), 2);
            config.insert(config.end(), pps.begin(), pps.end());
        }
    }
};
} // namespace

struct hhh_dec {
    Runtime runtime;
    Transform mft;
    // The renderer decodes frame n+1 before drawing frame n. Keep exactly
    // two shown pictures and never substitute a later picture for a missing one.
    Bytes header, input, pixels, previous;
    int64_t previousPts{-1};
    uint32_t width{}, height{}, stride{}, rows{};
    int64_t pts{-1};
    bool failed{};

    void negotiate() {
        for (DWORD i = 0; ; ++i) {
            ComPtr<IMFMediaType> t;
            check(mft->GetOutputAvailableType(0, i, &t));
            GUID subtype;
            check(t->GetGUID(MF_MT_SUBTYPE, &subtype));
            if (subtype != MFVideoFormat_NV12) continue;
            check(mft->SetOutputType(0, t.Get(), 0));
            check(MFGetAttributeSize(t.Get(), MF_MT_FRAME_SIZE, &width, &height));
            previous.clear();
            previousPts = -1;
            pixels.clear();
            pts = -1;
            rows = height;
            stride = MFGetAttributeUINT32(t.Get(), MF_MT_DEFAULT_STRIDE, width);
            MFVideoArea area{};
            if (SUCCEEDED(t->GetBlob(MF_MT_MINIMUM_DISPLAY_APERTURE,
                                     reinterpret_cast<BYTE *>(&area), sizeof(area), nullptr))) {
                require(area.OffsetX.value == 0 && area.OffsetY.value == 0 &&
                        area.Area.cx > 0 && area.Area.cy > 0 &&
                        uint32_t(area.Area.cx) <= width && uint32_t(area.Area.cy) <= height);
                width = area.Area.cx;
                height = area.Area.cy;
            }
            require(width && height && !(width & 1) && !(height & 1) &&
                    stride >= width && stride <= 4096 && rows <= 4096);
            return;
        }
    }

    hhh_dec(const uint8_t *avcc, size_t len) {
        require(avcc && len >= 11 && len <= 65536 && avcc[0] == 1 && (avcc[4] & 3) == 3);
        size_t pos = 6;
        unsigned count = avcc[5] & 31;
        require(count > 0);
        while (count--) appendNal(header, avcc, len, pos, 2);
        require(pos < len && avcc[pos]);
        count = avcc[pos++];
        while (count--) appendNal(header, avcc, len, pos, 2);
        check(CoCreateInstance(CLSID_CMSH264DecoderMFT, nullptr, CLSCTX_INPROC_SERVER,
                               IID_PPV_ARGS(&mft)));
        // The Microsoft H.264 decoder expects VT_UI4 here, the encoder VT_BOOL.
        setOption(mft.Get(), CODECAPI_AVLowLatencyMode, 1);
        check(mft->SetInputType(0, video(MFVideoFormat_H264).Get(), 0));
        negotiate();
        begin(mft.Get());
    }

    void decode(const uint8_t *data, size_t len, int64_t time, int64_t duration, bool key, bool show) {
        require(!failed && data && len && len <= 32 * 1024 * 1024);
        input.clear();
        if (key) input = header;
        size_t pos = 0;
        while (pos < len) appendNal(input, data, len, pos, 4);
        auto sample = allocate(input.size());
        {
            Lock lock(sample.Get());
            memcpy(lock.data, input.data(), input.size());
            check(lock.buffer->SetCurrentLength(DWORD(input.size())));
        }
        stamp(sample.Get(), time, duration);
        check(sample->SetUINT32(MFSampleExtension_CleanPoint, key));
        check(mft->ProcessInput(0, sample.Get(), 0));
        unsigned retries = 0;
        for (;;) {
            Sample result;
            auto hr = output(mft.Get(), result);
            // Under concurrent load the low-latency decoder can report
            // NEED_MORE_INPUT just before this picture becomes available.
            // Poll only the pending output. Never feed a later picture,
            // duplicate input or relax the exact timestamp check below.
            if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT && retries < 8) {
                ++retries;
                Sleep(1);
                continue;
            }
            if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
                negotiate();
                continue;
            }
            check(hr);
            int64_t decoded{};
            check(result->GetSampleTime(&decoded));
            require(decoded == time * 10);
            require(!MFGetAttributeUINT32(result.Get(), MFSampleExtension_FrameCorruption, FALSE));
            if (show) {
                Lock lock(result.Get());
                require(lock.length >= stride * rows * 3 / 2);
                previous.swap(pixels);
                previousPts = pts;
                pixels.resize(width * height * 4);
                fromNv12(lock.data, stride, rows, pixels.data(), width, height);
                pts = time;
            }
            return;
        }
    }
};

hhh_dec *hhh_dec_new(const uint8_t *avcc, size_t len) {
    try { return new hhh_dec(avcc, len); }
    catch (...) { return nullptr; }
}
int hhh_dec_decode(hhh_dec *dec, const uint8_t *data, size_t len, int64_t pts,
                   int64_t duration, int key, int show) {
    try { dec->decode(data, len, pts, duration, key != 0, show != 0); return 0; }
    catch (...) { dec->failed = true; return -1; }
}
int hhh_dec_wait(hhh_dec *dec) {
    return dec->failed ? -1 : int(!dec->pixels.empty());
}
const uint8_t *hhh_dec_bgra(hhh_dec *dec, uint32_t *w, uint32_t *h) {
    if (hhh_dec_wait(dec) != 1) return nullptr;
    *w = dec->width;
    *h = dec->height;
    return dec->pixels.data();
}
int hhh_dec_pixel(hhh_dec *dec, uint32_t x, uint32_t y, uint8_t out[4]) {
    if (hhh_dec_wait(dec) != 1 || x >= dec->width || y >= dec->height) return 0;
    memcpy(out, &dec->pixels[(y * dec->width + x) * 4], 4);
    return 1;
}
void hhh_dec_free(hhh_dec *dec) { delete dec; }

namespace {
struct Devices {
    IMFActivate **items{};
    UINT32 count{};
    Devices() {
        MFT_REGISTER_TYPE_INFO in{MFMediaType_Video, MFVideoFormat_NV12};
        MFT_REGISTER_TYPE_INFO out{MFMediaType_Video, MFVideoFormat_H264};
        MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                  &in, &out, &items, &count);
    }
    ~Devices() {
        for (UINT32 i = 0; i < count; ++i) items[i]->Release();
        CoTaskMemFree(items);
    }
};
// One request owns its completion state, never a pointer to an encoder,
// output sink or frame. A late callback after timeout can only signal this
// request; it cannot satisfy the next wait or access released stack data.
struct PendingEvent final : Microsoft::WRL::RuntimeClass<
    Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>, IMFAsyncCallback> {
    HANDLE ready = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    ComPtr<IMFMediaEventGenerator> source;
    ComPtr<IMFMediaEvent> received;
    HRESULT status = E_PENDING;
    SRWLOCK lock = SRWLOCK_INIT;

    // A timed-out subscription may never receive its callback. Cancel and
    // Invoke race for the one source reference, never for the encoder.
    ComPtr<IMFMediaEventGenerator> takeSource() noexcept {
        AcquireSRWLockExclusive(&lock);
        ComPtr<IMFMediaEventGenerator> lease = std::move(source);
        ReleaseSRWLockExclusive(&lock);
        return lease;
    }

    ~PendingEvent() { if (ready) CloseHandle(ready); }
    STDMETHOD(GetParameters)(DWORD *, DWORD *) override { return E_NOTIMPL; }
    STDMETHOD(Invoke)(IMFAsyncResult *result) override {
        auto lease = takeSource();
        if (!lease) return S_OK; // already retired by the failed encode
        status = lease->EndGetEvent(result, &received);
        SetEvent(ready);
        return S_OK;
    }
};

ComPtr<IMFMediaEvent> waitEvent(IMFMediaEventGenerator *events, ULONGLONG deadline,
                               ComPtr<PendingEvent> &request) {
    if (GetTickCount64() >= deadline) throw HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    request = Microsoft::WRL::Make<PendingEvent>();
    require(request && request->ready);
    request->source = events;
    check(events->BeginGetEvent(request.Get(), nullptr));
    auto now = GetTickCount64();
    if (now >= deadline ||
        WaitForSingleObject(request->ready, DWORD(deadline - now)) != WAIT_OBJECT_0 ||
        GetTickCount64() >= deadline)
        throw HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    check(request->status);
    require(request->received.Get() != nullptr);
    return request->received;
}

struct Encoder {
    Transform mft;
    ComPtr<IMFActivate> device;
    ComPtr<IMFMediaEventGenerator> events;
    unsigned requests{};
    bool abandoned{};
    ComPtr<PendingEvent> subscription;

    int fail() noexcept {
        // Once ProcessInput or output delivery has failed, the submitted
        // samples and timestamps may no longer agree. Never drain or reuse
        // this stream, and break the event queue -> callback -> source cycle
        // before the driver is asked to shut down.
        abandoned = true;
        if (subscription) {
            subscription->takeSource();
            subscription.Reset();
        }
        // An asynchronous hardware transform can be waiting for another
        // sample when output fails. ShutdownObject on a still-streaming MFT
        // can block during stack unwinding. Cancel the stream without a
        // drain, detach both client interfaces, then release the activation.
        if (mft) {
            mft->ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            mft->ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
        pending.clear();
        events.Reset();
        mft.Reset();
        if (device) {
            device->ShutdownObject();
            device.Reset();
        }
        return -1;
    }
    struct Timing { int64_t pts, duration; };
    std::deque<Timing> pending;
    Avc avc;
    ~Encoder() {
        if (device) device->ShutdownObject();
    }

    void setup(IMFActivate *item, uint32_t w, uint32_t h, uint32_t fps, uint32_t bitrate,
               uint32_t gop) {
        if (item) {
            device = item;
            check(item->ActivateObject(IID_PPV_ARGS(&mft)));
            ComPtr<IMFAttributes> attributes;
            check(mft->GetAttributes(&attributes));
            check(attributes->SetUINT32(MF_TRANSFORM_ASYNC_UNLOCK, TRUE));
            check(mft.As(&events));
        } else {
            check(CoCreateInstance(CLSID_CMSH264EncoderMFT, nullptr, CLSCTX_INPROC_SERVER,
                                   IID_PPV_ARGS(&mft)));
        }
        setOption(mft.Get(), CODECAPI_AVLowLatencyMode, 1, true);
        setOption(mft.Get(), CODECAPI_AVEncMPVDefaultBPictureCount, 0);
        setOption(mft.Get(), CODECAPI_AVEncMPVGOPSize, gop);
        auto out = video(MFVideoFormat_H264, w, h, fps);
        check(out->SetUINT32(MF_MT_AVG_BITRATE, bitrate));
        check(out->SetUINT32(MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base));
        check(mft->SetOutputType(0, out.Get(), 0));
        auto in = video(MFVideoFormat_NV12, w, h, fps);
        check(in->SetUINT32(MF_MT_DEFAULT_STRIDE, w));
        check(mft->SetInputType(0, in.Get(), 0));
        begin(mft.Get());
    }

    bool emit(hhh_sample_fn out, void *ctx) {
        Sample sample;
        HRESULT hr = output(mft.Get(), sample);
        if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) return false;
        check(hr);
        require(!pending.empty());
        auto expected = pending.front();
        pending.pop_front();
        int64_t time;
        check(sample->GetSampleTime(&time));
        require(time == expected.pts * 10);
        Lock lock(sample.Get());
        avc.parse(lock.data, lock.length);
        require(out(ctx, avc.frame.data(), avc.frame.size(), expected.pts, expected.duration,
                    int(avc.key)) == 0);
        return true;
    }

    // Hardware MFTs are event-driven. Never wait indefinitely for a driver.
    void pump(bool drain, hhh_sample_fn out, void *ctx) {
        require(!abandoned);
        if (!events) {
            while (emit(out, ctx)) {}
            return;
        }
        ULONGLONG deadline = GetTickCount64() + 2000;
        while (GetTickCount64() < deadline) {
            ComPtr<IMFMediaEvent> event;
            HRESULT hr = events->GetEvent(MF_EVENT_FLAG_NO_WAIT, &event);
            if (hr == MF_E_NO_EVENTS_AVAILABLE) {
                if (!drain && requests && pending.empty()) return;
                // A sleep between polls can consume a full scheduler tick
                // for every frame. Subscribe once for the empty queue and
                // keep the original deadline across all events. Never reuse
                // the transform after abandoning a pending subscription.
                abandoned = true;
                event = waitEvent(events.Get(), deadline, subscription);
                subscription.Reset();
                abandoned = false;
            } else {
                check(hr);
            }
            HRESULT status;
            check(event->GetStatus(&status));
            check(status);
            MediaEventType type;
            check(event->GetType(&type));
            if (type == METransformNeedInput) {
                ++requests;
                if (!drain && pending.empty()) return;
            } else if (type == METransformHaveOutput) {
                require(emit(out, ctx));
                if (!drain && pending.empty()) return;
            } else if (type == METransformDrainComplete && drain) {
                return;
            } else if (type == MEError) throw E_FAIL;
        }
        throw HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    }

    void encode(IMFSample *sample, int64_t pts, int64_t duration, bool force,
                hhh_sample_fn out, void *ctx) {
        require(!abandoned);
        if (events && !requests) pump(false, out, ctx);
        require(pending.size() < 16);
        if (force) setOption(mft.Get(), CODECAPI_AVEncVideoForceKeyFrame, 1);
        stamp(sample, pts, duration);
        check(mft->ProcessInput(0, sample, 0));
        if (events) --requests;
        pending.push_back({pts, duration});
        pump(false, out, ctx);
    }

    void finish(hhh_sample_fn out, void *ctx) {
        require(!abandoned);
        check(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0));
        check(mft->ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0));
        pump(true, out, ctx);
        require(pending.empty());
        check(mft->ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0));
    }
};

bool fits(hhh_rect r, uint32_t w, uint32_t h) {
    return r.w && r.h && r.x < w && r.y < h && r.w <= w - r.x && r.h <= h - r.y;
}
} // namespace

struct hhh_enc {
    Runtime runtime;
    uint32_t width, height, seed{2463534242u};
    Bytes canvas;
    std::unique_ptr<Encoder> encoder;

    hhh_enc(uint32_t w, uint32_t h, uint32_t fps, uint32_t bitrate, uint32_t gop)
        : width(w), height(h) {
        require(w && h && !(w & 1) && !(h & 1) && w <= 4096 && h <= 4096 &&
                w * h <= 4096 * 2160 && fps && fps <= 120 && bitrate && gop);
        Devices devices;
        for (UINT32 i = 0; i < devices.count; ++i) {
            try {
                auto trial = std::make_unique<Encoder>();
                trial->setup(devices.items[i], w, h, fps, bitrate, gop);
                encoder = std::move(trial);
                return;
            } catch (HRESULT) {
                // The next driver may support this resolution/profile.
            }
        }
        encoder = std::make_unique<Encoder>();
        encoder->setup(nullptr, w, h, fps, bitrate, gop);
    }

    void encode(const uint8_t *src, uint32_t stride, int64_t pts, int64_t duration, bool force,
                hhh_sample_fn out, void *ctx) {
        require(src && stride >= width * 4 && out);
        DWORD size = width * height * 3 / 2;
        auto sample = allocate(size);
        {
            Lock lock(sample.Get());
            toNv12(src, stride, lock.data, width, height);
            check(lock.buffer->SetCurrentLength(size));
        }
        encoder->encode(sample.Get(), pts, duration, force, out, ctx);
    }

    bool draw(const hhh_layer &layer) {
        auto dec = layer.dec;
        if (!dec || hhh_dec_wait(dec) != 1) return false;
        const auto &picture = dec->pts == layer.pts_us ? dec->pixels : dec->previous;
        if (picture.empty() || (dec->pts != layer.pts_us && dec->previousPts != layer.pts_us))
            return false;
        auto src = layer.src, dst = layer.dst;
        if (!fits(src, dec->width, dec->height) || !fits(dst, width, height)) return false;
        for (uint32_t y = 0; y < dst.h; ++y) {
            uint32_t row = src.y + y * src.h / dst.h;
            auto p = picture.data() + 4 * (row * dec->width + src.x);
            auto dest = canvas.data() + 4 * ((dst.y + y) * width + dst.x);
            if (dst.w == src.w) memcpy(dest, p, 4 * dst.w);
            else for (uint32_t x = 0; x < dst.w; ++x)
                memcpy(dest + 4*x, p + 4*(x * src.w / dst.w), 4);
        }
        return true;
    }
};

hhh_enc *hhh_enc_new(uint32_t w, uint32_t h, uint32_t fps, uint32_t bitrate, uint32_t gop) {
    try { return new hhh_enc(w, h, fps, bitrate, gop); }
    catch (...) { return nullptr; }
}

int hhh_enc_bgra(hhh_enc *enc, const uint8_t *bgra, uint32_t stride, int64_t pts, int64_t duration,
                 int force, hhh_sample_fn out, void *ctx) {
    try {
        enc->encode(bgra, stride, pts, duration, force != 0, out, ctx);
        return 0;
    } catch (...) { return enc->encoder->fail(); }
}

int hhh_enc_frame(hhh_enc *enc, const hhh_layer *layers, size_t count, int64_t pts, int64_t duration,
                  hhh_sample_fn out, void *ctx) {
    try {
        enc->canvas.assign(enc->width * enc->height * 4, 0x20);
        for (size_t i = 0; i < count; ++i)
            if (!enc->draw(layers[i])) return -4;
        enc->encode(enc->canvas.data(), 4 * enc->width, pts, duration, false, out, ctx);
        return 0;
    } catch (...) { return enc->encoder->fail(); }
}

int hhh_enc_solid(hhh_enc *enc, uint32_t rgb, uint32_t number, uint32_t noise,
                  int64_t pts, int64_t duration, hhh_sample_fn out, void *ctx) {
    try {
        uint32_t w = enc->width, h = enc->height, cell = w / 16;
        enc->canvas.resize(w * h * 4);
        auto &seed = enc->seed;
        require(noise <= 255);
        for (uint32_t y = 0; y < h; ++y) {
            for (uint32_t x = 0; x < w; ++x) {
                uint32_t value = rgb;
                if (y < h / 8 && x < cell * 16)
                    value = (number >> (15 - x / cell)) & 1 ? 0xffffff : 0;
                else if (noise) {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    value ^= seed % (noise + 1) * 0x010101;
                }
                value |= 0xff000000;
                memcpy(&enc->canvas[4 * (y * w + x)], &value, 4);
            }
        }
        enc->encode(enc->canvas.data(), 4 * w, pts, duration, false, out, ctx);
        return 0;
    } catch (...) { return enc->encoder->fail(); }
}

int hhh_enc_finish(hhh_enc *enc, hhh_sample_fn out, void *ctx) {
    try { enc->encoder->finish(out, ctx); return 0; }
    catch (...) { return enc->encoder->fail(); }
}
int hhh_enc_hardware(hhh_enc *enc) { return enc->encoder->device.Get() != nullptr; }
size_t hhh_enc_avcc(hhh_enc *enc, uint8_t *out, size_t limit) {
    const auto &config = enc->encoder->avc.config;
    if (config.empty() || config.size() > limit) return 0;
    memcpy(out, config.data(), config.size());
    return config.size();
}
void hhh_enc_free(hhh_enc *enc) { delete enc; }
