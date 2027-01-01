// No capture or video libraries are required to view a saved still.
#define NOMINMAX
#include <windows.h>
#include <wincodec.h>
#include <wrl/client.h>
#include <algorithm>
#include <cstdint>
#include <vector>
#include "paint.h"

namespace {
using Bytes = std::vector<uint8_t>;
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

} // namespace

extern "C" int hhh_show_image(const uint8_t *data, size_t len) noexcept try {
    PictureApartment apartment;
    if (FAILED(apartment.status) && apartment.status != RPC_E_CHANGED_MODE) return 0;
    PictureWindow picture;
    return picture.decode(data, len) && picture.show() ? 1 : 0;
} catch (...) {
    return 0;
}
