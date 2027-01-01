// The playback thread owns the HWND and decoder together. Only compressed
// samples cross threads, bounded even during a seek with long pre-roll.
#include "codec.h"

#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <wincodec.h>
#include <wrl/client.h>
#include <algorithm>
#include <array>
#include <chrono>
#include <condition_variable>
#include <deque>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

namespace {
using Clock = std::chrono::steady_clock;
using Bytes = std::vector<uint8_t>;
using Format = std::shared_ptr<const Bytes>;
using Lock = std::lock_guard<std::mutex>;
constexpr size_t maxBytes = 64 * 1024 * 1024;
constexpr size_t maxSamples = 512;

struct Packet {
    Format format;
    Bytes data;
    int64_t pts, duration;
    bool key, show;
};
}

struct hhh_player {
    HANDLE changed = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    std::thread worker;
    std::mutex mutex;
    std::condition_variable started;
    bool open = false, closed = false, seeking = false, playing = false;
    int status = 0;
    std::array<double, 8> bounds{};
    bool moved = false;
    uint64_t generation = 0;
    int64_t anchor = 0;
    Clock::time_point origin;
    Format format;
    std::deque<Packet> queue;
    size_t bytes = 0;

    int64_t now() const {
        if (!playing) return anchor;
        auto elapsed = std::chrono::duration_cast<std::chrono::microseconds>(Clock::now() - origin);
        return anchor > INT64_MAX - elapsed.count() ? INT64_MAX : anchor + elapsed.count();
    }

    void set(int64_t at, bool play) {
        anchor = at;
        origin = Clock::now();
        playing = play;
        SetEvent(changed);
    }

    ~hhh_player() {
        if (worker.joinable()) {
            {
                Lock lock(mutex);
                closed = true;
                SetEvent(changed);
            }
            worker.join();
        }
        if (changed) CloseHandle(changed);
    }
};

namespace {
void paintPicture(HWND window, const uint8_t *pixels, uint32_t sw, uint32_t sh) {
    PAINTSTRUCT ps;
    HDC dc = BeginPaint(window, &ps);
    RECT area;
    GetClientRect(window, &area);
    const int w = area.right, h = area.bottom;
    if (pixels && sw && sh && w && h) {
        const double scale = std::min(double(w) / sw, double(h) / sh);
        const int dw = int(scale * sw), dh = int(scale * sh);
        const int x = (w - dw) / 2, y = (h - dh) / 2;
        BITMAPINFO info{};
        info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        info.bmiHeader.biWidth = LONG(sw);
        info.bmiHeader.biHeight = -LONG(sh);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        SetStretchBltMode(dc, COLORONCOLOR);
        if (StretchDIBits(dc, x, y, dw, dh, 0, 0, sw, sh, pixels, &info, DIB_RGB_COLORS, SRCCOPY) > 0)
            ExcludeClipRect(dc, x, y, x + dw, y + dh);
    }
    FillRect(dc, &area, HBRUSH(GetStockObject(BLACK_BRUSH)));
    EndPaint(window, &ps);
}

// A blocking Tauri worker owns the top-level window and its message loop.
// Decode only PNG, in memory, and release the source stream before showing it.
struct PictureWindow {
    HWND window = nullptr;
    UINT width = 0, height = 0;
    Bytes bgra;

    ~PictureWindow() {
        if (window) DestroyWindow(window);
        if (!bgra.empty()) SecureZeroMemory(bgra.data(), bgra.size());
    }

    bool decode(const uint8_t *data, size_t len) {
        using Microsoft::WRL::ComPtr;
        if (!data || !len || len > 4 * 1024 * 1024) return false;
        ComPtr<IWICImagingFactory> factory;
        ComPtr<IWICStream> stream;
        ComPtr<IWICBitmapDecoder> decoder;
        ComPtr<IWICBitmapFrameDecode> frame;
        ComPtr<IWICFormatConverter> converter;
        if (FAILED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER,
                                    IID_PPV_ARGS(&factory))) ||
            FAILED(factory->CreateStream(&stream)) ||
            FAILED(stream->InitializeFromMemory(const_cast<BYTE *>(data), DWORD(len))) ||
            FAILED(CoCreateInstance(CLSID_WICPngDecoder, nullptr, CLSCTX_INPROC_SERVER,
                                    IID_PPV_ARGS(&decoder))) ||
            FAILED(decoder->Initialize(stream.Get(), WICDecodeMetadataCacheOnDemand)) ||
            FAILED(decoder->GetFrame(0, &frame)) ||
            FAILED(frame->GetSize(&width, &height)) ||
            !width || !height || width > 768 || height > 768 ||
            FAILED(factory->CreateFormatConverter(&converter)) ||
            FAILED(converter->Initialize(frame.Get(), GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone, nullptr, 0, WICBitmapPaletteTypeCustom))) return false;
        bgra.resize(width * height * 4);
        return SUCCEEDED(converter->CopyPixels(nullptr, width * 4, UINT(bgra.size()), bgra.data()));
    }

    static LRESULT CALLBACK proc(HWND hwnd, UINT msg, WPARAM key, LPARAM data) {
        if (msg == WM_NCCREATE) {
            auto *self = static_cast<PictureWindow *>(reinterpret_cast<CREATESTRUCTW *>(data)->lpCreateParams);
            self->window = hwnd;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(self));
        }
        auto *self = reinterpret_cast<PictureWindow *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (self) {
            if (msg == WM_PAINT) {
                paintPicture(hwnd, self->bgra.data(), self->width, self->height);
                return 0;
            }
            if (msg == WM_ERASEBKGND) return 1;
            if (msg == WM_KEYDOWN && key == VK_ESCAPE) {
                DestroyWindow(hwnd);
                return 0;
            }
            if (msg == WM_NCDESTROY) {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                self->window = nullptr;
            }
        }
        return DefWindowProcW(hwnd, msg, key, data);
    }

    bool show() {
        static const ATOM atom = [] {
            WNDCLASSW cls{};
            cls.hInstance = GetModuleHandleW(nullptr);
            cls.lpszClassName = L"hhh.WindowImage";
            cls.style = CS_HREDRAW | CS_VREDRAW;
            cls.lpfnWndProc = proc;
            cls.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
            return RegisterClassW(&cls);
        }();
        RECT area{0, 0, LONG(width), LONG(height)};
        if (!atom || !AdjustWindowRect(&area, WS_OVERLAPPEDWINDOW, FALSE)) return false;
        RECT desktop{};
        if (!SystemParametersInfoW(SPI_GETWORKAREA, 0, &desktop, 0)) return false;
        LONG w = std::min(desktop.right - desktop.left, std::max(320L, area.right - area.left));
        LONG h = std::min(desktop.bottom - desktop.top, std::max(240L, area.bottom - area.top));
        if (!CreateWindowExW(0, MAKEINTRESOURCEW(atom), L"hhh", WS_OVERLAPPEDWINDOW,
                (desktop.left + desktop.right - w) / 2, (desktop.top + desktop.bottom - h) / 2,
                w, h, nullptr, nullptr, GetModuleHandleW(nullptr), this)) return false;
        ShowWindow(window, SW_SHOW);
        MSG message;
        while (window) {
            if (GetMessageW(&message, nullptr, 0, 0) <= 0) return false;
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        return true;
    }
};

struct PictureApartment {
    HRESULT status = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    ~PictureApartment() { if (SUCCEEDED(status)) CoUninitialize(); }
};

struct Panel {
    hhh_player &player;
    HWND window = nullptr;
    std::unique_ptr<hhh_dec, decltype(&hhh_dec_free)> decoder{nullptr, hhh_dec_free};
    Format format;
    uint64_t generation = 0;
    int64_t until = 0;
    bool visible = false;

    ~Panel() {
        if (window) DestroyWindow(window);
    }

    void paint() {
        uint32_t sw = 0, sh = 0;
        const auto *pixels = visible ? hhh_dec_bgra(decoder.get(), &sw, &sh) : nullptr;
        paintPicture(window, pixels, sw, sh);
    }

    static LRESULT CALLBACK proc(HWND hwnd, UINT msg, WPARAM key, LPARAM data) {
        if (msg == WM_NCCREATE) {
            auto *p = static_cast<Panel *>(reinterpret_cast<CREATESTRUCTW *>(data)->lpCreateParams);
            p->window = hwnd;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(p));
        }
        auto *p = reinterpret_cast<Panel *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (p) {
            switch (msg) {
            case WM_PAINT:
                p->paint();
                return 0;
            case WM_ERASEBKGND:
                return 1;
            case WM_NCHITTEST:
                return HTTRANSPARENT;
            case WM_MOUSEACTIVATE:
                return MA_NOACTIVATE;
            case WM_NCDESTROY: {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                Lock lock(p->player.mutex);
                p->window = nullptr;
                p->player.closed = true;
                break;
            }
            }
        }
        return DefWindowProcW(hwnd, msg, key, data);
    }

    bool create(HWND parent) {
        static const ATOM atom = [] {
            WNDCLASSW cls{};
            cls.hInstance = GetModuleHandleW(nullptr);
            cls.lpszClassName = L"hhh.NativePlayer";
            cls.style = CS_HREDRAW | CS_VREDRAW;
            cls.lpfnWndProc = proc;
            cls.hCursor = LoadCursorW(nullptr, MAKEINTRESOURCEW(32512));
            return RegisterClassW(&cls);
        }();
        DWORD pid = 0;
        if (!GetWindowThreadProcessId(parent, &pid) || pid != GetCurrentProcessId()) return false;
        // Give the GDI player its own opaque composition surface. A plain child
        // can paint successfully behind WebView2's accelerated content.
        if (!atom || !CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_LAYERED, MAKEINTRESOURCEW(atom),
                                      L"", WS_CHILD, 0, 0, 0, 0, parent, nullptr,
                                      GetModuleHandleW(nullptr), this)) return false;
        return SetLayeredWindowAttributes(window, 0, 255, LWA_ALPHA) != FALSE;
    }

    void place(const std::array<double, 8> &b) {
        RECT client{};
        if (!window || !GetClientRect(GetParent(window), &client)) return;
        if (!b[6] || !b[7]) {
            ShowWindow(window, SW_HIDE);
            return;
        }
        const int w = client.right, h = client.bottom;
        const int x = int(b[0] * w), y = int(b[1] * h);
        auto clip = CreateRectRgn(int(b[4]*w)-x, int(b[5]*h)-y,
                                  int((b[4]+b[6])*w)-x, int((b[5]+b[7])*h)-y);
        if (!clip || !SetWindowRgn(window, clip, FALSE)) {
            if (clip) DeleteObject(clip);
            ShowWindow(window, SW_HIDE);
            return;
        }
        SetWindowPos(window, HWND_TOP, x, y, int(b[2]*w), int(b[3]*h), SWP_NOACTIVATE | SWP_SHOWWINDOW);
        InvalidateRect(window, nullptr, FALSE);
    }

    bool decode(const Packet &s) {
        if (format != s.format) {
            decoder.reset(hhh_dec_new(s.format->data(), s.format->size()));
            format = s.format;
        }
        if (!decoder || hhh_dec_decode(decoder.get(), s.data.data(), s.data.size(), s.pts,
                                       s.duration, s.key, s.show) < 0) return false;
        return !s.show || hhh_dec_wait(decoder.get()) == 1;
    }

    void display(bool show) {
        if (window && (show || visible)) InvalidateRect(window, nullptr, FALSE);
        visible = show;
    }

    void run() {
        auto &p = player;
        for (;;) {
            MSG msg;
            while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
                if (msg.message == WM_QUIT) return;
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::unique_lock lock(p.mutex);
            if (p.closed) return;
            if (p.moved) {
                auto bounds = p.bounds;
                p.moved = false;
                lock.unlock();
                place(bounds);
                continue;
            }
            if (generation != p.generation) {
                generation = p.generation;
                display(false);
                format.reset();
                lock.unlock();
                decoder.reset();
                continue;
            }
            const int64_t at = p.now();
            if (!p.seeking && !p.queue.empty() && p.queue.front().pts <= at) {
                auto packet = std::move(p.queue.front());
                p.queue.pop_front();
                p.bytes -= packet.data.size();
                lock.unlock();
                const bool ok = decode(packet);
                lock.lock();
                if (!ok && generation == p.generation) {
                    p.status = 2;
                    return;
                }
                until = packet.pts + packet.duration;
                display(packet.show && generation == p.generation && until > p.now());
                if (visible) p.status = 1;
                continue;
            }
            // Clear an expired picture over a gap; paused panels need no polling.
            if (visible && at >= until) display(false);
            DWORD timeout = INFINITE;
            if (!p.seeking && p.playing && (visible || !p.queue.empty())) {
                auto due = visible ? until : INT64_MAX;
                if (!p.queue.empty()) due = std::min(due, p.queue.front().pts);
                timeout = DWORD((std::min<int64_t>(due - at, 60000000) + 999) / 1000);
            }
            lock.unlock();
            if (MsgWaitForMultipleObjectsEx(1, &p.changed, timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
                == WAIT_FAILED) return;
        }
    }
};

void play(hhh_player *p, HWND parent) {
    try {
        Panel panel{*p};
        const bool ok = !parent || panel.create(parent);
        {
            Lock lock(p->mutex);
            p->open = ok;
            p->closed = !ok;
            p->started.notify_one();
        }
        if (ok) panel.run();
    } catch (...) {
        Lock lock(p->mutex);
        p->status = 2;
    }
    Lock lock(p->mutex);
    p->closed = true;
    p->started.notify_one();
}
} // namespace

void hhh_player_place(hhh_player *p, const double *box) {
    Lock lock(p->mutex);
    std::copy_n(box, p->bounds.size(), p->bounds.begin());
    p->moved = true;
    SetEvent(p->changed);
}

hhh_player *hhh_player_new(uintptr_t parent) try {
    auto p = std::make_unique<hhh_player>();
    if (!p->changed) return nullptr;
    p->worker = std::thread(play, p.get(), reinterpret_cast<HWND>(parent));
    std::unique_lock lock(p->mutex);
    p->started.wait(lock, [&] { return p->open || p->closed; });
    return p->closed ? nullptr : p.release();
} catch (...) {
    return nullptr;
}

int hhh_player_format(hhh_player *p, const uint8_t *avcc, size_t len) try {
    if (len < 7 || len > 65536 || avcc[0] != 1 || (avcc[4] & 3) != 3) return -1;
    auto format = std::make_shared<Bytes>(avcc, avcc + len);
    Lock lock(p->mutex);
    if (p->closed) return -1;
    p->format = std::move(format);
    return 0;
} catch (...) {
    return -1;
}

void hhh_player_flush(hhh_player *p) {
    Lock lock(p->mutex);
    ++p->generation;
    p->seeking = true;
    p->queue.clear();
    p->bytes = 0;
    p->status = 0;
    SetEvent(p->changed);
}

int hhh_player_enqueue(hhh_player *p, const uint8_t *data, size_t len,
                       int64_t pts, int64_t duration, int key, int show) try {
    Lock lock(p->mutex);
    if (pts < 0 || p->closed || !p->format || !len || len > maxBytes - p->bytes ||
        p->queue.size() >= maxSamples || duration <= 0 || pts > INT64_MAX - duration)
        return -1;
    p->queue.push_back({p->format, Bytes(data, data + len), pts, duration, key != 0, show != 0});
    p->bytes += len;
    if (!p->seeking) SetEvent(p->changed);
    return 0;
} catch (...) {
    return -1;
}

void hhh_player_set_clock(hhh_player *p, int64_t at, float rate) {
    Lock lock(p->mutex);
    p->seeking = false;
    p->set(std::max<int64_t>(0, at), rate > 0);
}

int hhh_player_clock(hhh_player *p, int64_t *at, float *rate) {
    Lock lock(p->mutex);
    if (p->closed) return 0;
    *at = p->now();
    *rate = p->playing ? 1.f : 0.f;
    return 1;
}

int hhh_player_ready(hhh_player *p) {
    Lock lock(p->mutex);
    return !p->closed && !p->seeking && p->bytes < maxBytes / 2 && p->queue.size() < maxSamples / 2;
}

int hhh_player_status(hhh_player *p) {
    Lock lock(p->mutex);
    return p->status;
}

void hhh_player_free(hhh_player *p) {
    delete p;
}


extern "C" int hhh_show_image(const uint8_t *data, size_t len) noexcept try {
    PictureApartment apartment;
    if (FAILED(apartment.status) && apartment.status != RPC_E_CHANGED_MODE) return 0;
    PictureWindow picture;
    return picture.decode(data, len) && picture.show() ? 1 : 0;
} catch (...) {
    return 0;
}
