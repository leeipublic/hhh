// One WGC item per explicit choice. Only the picker's native dialog sees
// window names. The media service gets a single-use token, then encoded
// samples and masked thumbnails via the same callbacks as on macOS.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <winver.h>
#include <dwmapi.h>
#include <psapi.h>
#include <wtsapi32.h>
#include <d3d11.h>
#include <d3dcompiler.h>
#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.Graphics.Capture.h>
#include <winrt/Windows.Graphics.DirectX.Direct3D11.h>
#include <windows.graphics.capture.interop.h>
#include <windows.graphics.directx.direct3d11.interop.h>
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <future>
#include <map>
#include <mutex>
#include <vector>
#include "codec.h"

extern "C" int64_t hhh_media_tick() {
    LARGE_INTEGER time{}, frequency{};
    QueryPerformanceFrequency(&frequency);
    QueryPerformanceCounter(&time);
    return time.QuadPart / frequency.QuadPart * 1000000 +
           time.QuadPart % frequency.QuadPart * 1000000 / frequency.QuadPart;
}

extern "C" uint64_t hhh_media_footprint() {
    PROCESS_MEMORY_COUNTERS info{};
    return GetProcessMemoryInfo(GetCurrentProcess(), &info, sizeof info) ? info.WorkingSetSize : 0;
}

namespace {
using namespace winrt::Windows::Graphics::Capture;
using winrt::Windows::Graphics::SizeInt32;
using winrt::Windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
using winrt::Windows::Graphics::DirectX::DirectXPixelFormat;
using winrt::com_ptr;
using winrt::check_hresult;

struct Apartment {
    Apartment() {
        // WinRT caches agile factories. Keep the MTA alive between the
        // support probe, a picker on another thread and the capture workers.
        struct Lifetime {
            CO_MTA_USAGE_COOKIE cookie{};
            Lifetime() { check_hresult(CoIncrementMTAUsage(&cookie)); }
            ~Lifetime() {
                winrt::clear_factory_cache();
                CoDecrementMTAUsage(cookie);
            }
        };
        static Lifetime lifetime;
        winrt::init_apartment();
    }
    ~Apartment() { winrt::uninit_apartment(); }
};

struct Layout {
    uint32_t width, height, count, rects[16][4];
};
struct Sink {
    void *ctx;
    int64_t (*arrive)(void *, int64_t);
    int (*layout)(void *, uint32_t, uint32_t, Layout *);
    uint32_t (*decide)(void *, int64_t, const uint8_t *, size_t);
    uint32_t (*confirm)(void *, int);
    void (*format)(void *, const uint8_t *, size_t, uint32_t, uint32_t, int);
    void (*sample)(void *, int64_t, int, const uint8_t *, size_t);
    void (*event)(void *, uint32_t, int64_t, int64_t);
    void (*release)(void *);
    int (*inspect_image)(void *, int64_t, const uint8_t *, size_t);
    void (*image_pixels)(void *, int64_t, const uint8_t *, uint32_t, uint32_t, size_t);
    int (*image_idle)(void *);
};
struct Config {
    int stills;
    int64_t frame_interval_us, confirm_us, measure_us;
    int images;
    int64_t video_interval_us;
};
enum { EmitHeld = 1, DropHeld = 2, Adopt = 4, Hold = 8, Key = 16 };
enum { Boundary = 1, SignalLost, Stopped, EncoderFailure, Stale, Resize, ImageReset = 8, ImageUnmeasured = 9 };
enum { Ok, Cancelled, Unsupported, Refused, Busy, Unused, Expired, Failed, Blocked };
// Normalized stop codes understood by capture::stop_reason.
enum StopCode { Permission = -3801, TargetGone = -3815, Paused = -3821, CodecError = -12900 };

bool unlocked() {
    LPWSTR data = nullptr;
    DWORD size = 0;
    if (!WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION,
                                     WTSSessionInfoEx, &data, &size)) return false;
    auto info = reinterpret_cast<WTSINFOEXW *>(data);
    bool ok = size >= sizeof(*info) && info->Level == 1 &&
              info->Data.WTSInfoExLevel1.SessionState == WTSActive &&
              info->Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_UNLOCK;
    WTSFreeMemory(data);
    BOOL active = FALSE;
    return ok && GetUserObjectInformationW(GetThreadDesktop(GetCurrentThreadId()), UOI_IO,
                                           &active, sizeof active, &size) && active;
}

bool suspended(UINT msg, WPARAM w) {
    // Even a resume/unlock alone invalidates consent. The worker could
    // have missed the preceding transition while blocked in a driver.
    return msg == WM_WTSSESSION_CHANGE || msg == WM_QUERYENDSESSION || msg == WM_ENDSESSION ||
           (msg == WM_POWERBROADCAST && (w == PBT_APMSUSPEND || w == PBT_APMRESUMECRITICAL ||
                                         w == PBT_APMRESUMESUSPEND || w == PBT_APMRESUMEAUTOMATIC));
}

// A top-level window receives suspend broadcasts even when WGC is silent.
// Drain these before accepting output too, including after a long encode.
struct SessionGuard {
    HWND window = CreateWindowW(L"STATIC", L"", WS_POPUP, 0,0,0,0, nullptr, nullptr, nullptr, nullptr);
    bool interrupted = false;
    WNDPROC previous{};
    static LRESULT CALLBACK proc(HWND h, UINT msg, WPARAM w, LPARAM l) {
        auto self = reinterpret_cast<SessionGuard *>(GetWindowLongPtrW(h, GWLP_USERDATA));
        if (suspended(msg, w)) self->interrupted = true;
        return CallWindowProcW(self->previous, h, msg, w, l);
    }
    SessionGuard() {
        if (!window || !WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION)) {
            if (window) DestroyWindow(window);
            throw Paused;
        }
        SetLastError(ERROR_SUCCESS);
        if (!SetWindowLongPtrW(window, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(this)) &&
            GetLastError() != ERROR_SUCCESS) {
            interrupted = true;
            return;
        }
        previous = reinterpret_cast<WNDPROC>(
            SetWindowLongPtrW(window, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(&proc)));
        if (!previous) interrupted = true;
    }
    bool valid() {
        MSG msg;
        while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
            if (msg.message == WM_QUIT) interrupted = true;
            DispatchMessageW(&msg);
        }
        // Fail closed even if the input desktop changes only briefly,
        // e.g. during encode, and no WTS message was delivered.
        if (!interrupted && !unlocked()) interrupted = true;
        return !interrupted;
    }
    ~SessionGuard() {
        WTSUnRegisterSessionNotification(window);
        DestroyWindow(window);
    }
};

bool protectedWindow(HWND window) {
    DWORD affinity{};
    if (GetWindowDisplayAffinity(window, &affinity) && affinity != WDA_NONE) return true;
    if (window == GetDesktopWindow() || window == GetShellWindow()) return true;
    wchar_t cls[256]{};
    if (!GetClassNameW(window, cls, ARRAYSIZE(cls))) return true;
    for (auto name : {L"Progman", L"WorkerW", L"Shell_TrayWnd", L"Shell_SecondaryTrayWnd"})
        if (!_wcsicmp(cls, name)) return true;
    return false;
}

// Keep a session observer across the gap between the picker and start.
// Hand over only after the capture thread has registered its own guard.
struct PendingSession {
    winrt::handle done{CreateEventW(nullptr, TRUE, FALSE, nullptr)};
    bool valid = false;
    std::thread worker;

    PendingSession() {
        if (!done) throw Paused;
        std::promise<bool> ready;
        auto result = ready.get_future();
        worker = std::thread([this, signal = std::move(ready)]() mutable {
            bool announced = false;
            try {
                SessionGuard guard;
                signal.set_value(guard.valid());
                announced = true;
                HANDLE event = done.get();
                while (guard.valid()) {
                    auto r = MsgWaitForMultipleObjectsEx(1, &event, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                    if (r == WAIT_OBJECT_0) {
                        valid = guard.valid();
                        return;
                    }
                    if (r != WAIT_OBJECT_0 + 1) return;
                }
            } catch (...) {
                if (!announced) signal.set_value(false);
            }
        });
        if (!result.get()) {
            finish();
            throw Paused;
        }
    }
    bool finish() {
        if (worker.joinable()) {
            SetEvent(done.get());
            worker.join();
        }
        return valid;
    }
    ~PendingSession() { finish(); }
};

struct Target {
    HWND window;
    DWORD pid{};
    std::unique_ptr<PendingSession> pending;
    FILETIME born{};
    winrt::handle process;
    GraphicsCaptureItem item{nullptr};
    std::shared_ptr<std::atomic_bool> closed = std::make_shared<std::atomic_bool>(false);
    GraphicsCaptureItem::Closed_revoker revoked;
    int64_t expires{};
    explicit Target(HWND h) : window(h) {}
    bool valid() const {
        if (*closed) return false;
        DWORD owner{};
        GetWindowThreadProcessId(window, &owner);
        FILETIME created{}, other{};
        // A transient loss of ownership or capture permission cancels
        // the selection, including when detected in an encoder callback.
        if (owner != pid || protectedWindow(window) || WaitForSingleObject(process.get(), 0) != WAIT_TIMEOUT ||
            !GetProcessTimes(process.get(), &created, &other, &other, &other) ||
            CompareFileTime(&born, &created) != 0 || GetAncestor(window, GA_ROOT) != window ||
            GetWindow(window, GW_OWNER)) *closed = true;
        return !*closed;
    }
    // A minimized window may resume on the same item. Leaving the desktop
    // instead consumes this selection, including during a delayed encode.
    bool ready() const;
    bool visible() const {
        DWORD cloaked = 0;
        return IsWindowVisible(window) && !IsIconic(window) &&
               SUCCEEDED(DwmGetWindowAttribute(window, DWMWA_CLOAKED, &cloaked, sizeof cloaked)) && !cloaked;
    }
};

using Choice = std::shared_ptr<Target>;
using Factory = com_ptr<IGraphicsCaptureItemInterop>;
Factory factory() {
    return winrt::get_activation_factory<GraphicsCaptureItem, IGraphicsCaptureItemInterop>();
}

// Compare the visible physical frame with the union of actual monitors.
// A virtual-screen bounding box would also include holes in an L-shaped
// desktop. Use no window DC and do not move or restyle the target.
struct Uncovered {
    HRGN region;
    explicit Uncovered(const RECT &bounds) : region(CreateRectRgnIndirect(&bounds)) {}
    Uncovered(const Uncovered &) = delete;
    Uncovered &operator=(const Uncovered &) = delete;
    ~Uncovered() { if (region) DeleteObject(region); }
    bool subtract(const RECT &display) {
        auto covered = CreateRectRgnIndirect(&display);
        if (!covered) return false;
        int result = CombineRgn(region, region, covered, RGN_DIFF);
        DeleteObject(covered);
        return result != ERROR;
    }
    static BOOL CALLBACK visit(HMONITOR, HDC, LPRECT display, LPARAM param) {
        return reinterpret_cast<Uncovered *>(param)->subtract(*display);
    }
    bool empty() const {
        RECT box{};
        return region && GetRgnBox(region, &box) == NULLREGION;
    }
};

// Check the current physical display each time. A single monitor can
// prove coverage without allocating regions. Spanning windows and any
// uncertain lookup still require the complete union, including its gaps.
bool displaysCover(const RECT &bounds) {
    MONITORINFO info{sizeof info};
    auto monitor = MonitorFromRect(&bounds, MONITOR_DEFAULTTONULL);
    if (monitor && GetMonitorInfoW(monitor, &info) &&
        bounds.left >= info.rcMonitor.left && bounds.top >= info.rcMonitor.top &&
        bounds.right <= info.rcMonitor.right && bounds.bottom <= info.rcMonitor.bottom)
        return true;
    Uncovered outside(bounds);
    return outside.region &&
           EnumDisplayMonitors(nullptr, nullptr, Uncovered::visit, LPARAM(&outside)) &&
           outside.empty();
}

// WGC may return black for parts of a normal window outside the physical
// desktop. Do not infer availability from pixel colours or sample the desktop.
bool fullyDisplayed(HWND target) {
    auto previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    if (!previous) return false;
    RECT bounds{};
    bool known = SUCCEEDED(DwmGetWindowAttribute(target, DWMWA_EXTENDED_FRAME_BOUNDS,
                                                &bounds, sizeof bounds)) || GetWindowRect(target, &bounds);
    bool complete = known && !IsRectEmpty(&bounds) && displaysCover(bounds);
    SetThreadDpiAwarenessContext(previous);
    return complete;
}

bool Target::ready() const {
    if (!valid() || !visible()) return false;
    if (fullyDisplayed(window)) return true;
    if (visible()) *closed = true;
    return false;
}

// Borrowed for the blocking call only. Mirrors PickerText in native_capture.rs.
struct PickerText {
    const wchar_t *title, *hint, *select, *cancel;
};

struct Picker {
    PickerText text;
    Factory interop = factory();
    std::vector<std::wstring> excluded;
    std::vector<std::pair<std::wstring, Choice>> choices;
    Choice chosen;
    void add(HWND h) {
        auto t = std::make_shared<Target>(h);
        if (protectedWindow(h) || !t->visible() || GetWindow(h, GW_OWNER) || (GetWindowLongW(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW))
            return;
        if (!GetWindowThreadProcessId(h, &t->pid) || t->pid == GetCurrentProcessId()) return;
        t->process.attach(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, t->pid));
        FILETIME other{};
        if (!t->process || !GetProcessTimes(t->process.get(), &t->born, &other, &other, &other)) return;
        wchar_t path[1024]{};
        DWORD n = ARRAYSIZE(path);
        if (!QueryFullProcessImageNameW(t->process.get(), 0, path, &n)) return;
        std::wstring image(path);
        auto name = image.substr(image.find_last_of(L"\\/") + 1);
        // Bundle IDs are not Windows process names. Block other instances
        // of this executable as well as the process checked above.
        wchar_t own[1024]{};
        DWORD length = GetModuleFileNameW(nullptr, own, ARRAYSIZE(own));
        if (!length || length >= ARRAYSIZE(own)) return;
        auto leaf = wcsrchr(own, L'\\');
        if (!excluded.empty() && !_wcsicmp(name.c_str(), leaf ? leaf + 1 : own)) return;
        for (auto &id : excluded)
            if (!_wcsicmp(name.c_str(), id.c_str()) || !_wcsicmp(path, id.c_str())) return;

        // Bind before displaying the choice. Never resolve an HWND again
        // to resume or recover. No session or frame pool exists at pick time.
        check_hresult(interop->CreateForWindow(h, winrt::guid_of<GraphicsCaptureItem>(),
                                              winrt::put_abi(t->item)));
        t->revoked = t->item.Closed(winrt::auto_revoke, [flag = t->closed](auto&&, auto&&) {
            *flag = true;
        });
        auto title = t->item.DisplayName();
        RECT rect{};
        if (title.empty() || !t->valid() || !GetWindowRect(h, &rect)) return;
        auto position = L" [" + std::to_wstring(rect.left) + L", " + std::to_wstring(rect.top) +
                        L" · " + std::to_wstring(rect.right - rect.left) + L"×" +
                        std::to_wstring(rect.bottom - rect.top) + L"] ";
        choices.emplace_back(name + position + title.c_str(), t);
    }
    static BOOL CALLBACK enumerate(HWND h, LPARAM context) noexcept {
        auto &picker = *reinterpret_cast<Picker *>(context);
        try { picker.add(h); } catch (...) {} // unavailable or protected
        return picker.choices.size() < 128;
    }
    static INT_PTR CALLBACK dialog(HWND h, UINT msg, WPARAM w, LPARAM l) noexcept {
        if (msg == WM_INITDIALOG) {
            auto p = reinterpret_cast<Picker *>(l);
            if (!WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION)) {
                EndDialog(h, Refused);
                return TRUE;
            }
            SetWindowLongPtrW(h, DWLP_USER, l);
            if (!SetWindowTextW(h, p->text.title)) {
                EndDialog(h, Failed);
                return TRUE;
            }
            // Use the dialog's font and units together, including at high DPI.
            auto control = [h](int id, const wchar_t *cls, const wchar_t *text, DWORD style, RECT r) {
                MapDialogRect(h, &r);
                HWND child = CreateWindowExW(0, cls, text, WS_CHILD | WS_VISIBLE | style,
                    r.left, r.top, r.right - r.left, r.bottom - r.top, h,
                    reinterpret_cast<HMENU>(INT_PTR(id)), GetModuleHandleW(nullptr), nullptr);
                if (child) SendMessageW(child, WM_SETFONT, SendMessageW(h, WM_GETFONT, 0, 0), TRUE);
                return child;
            };
            auto list = control(10, L"LISTBOX", L"", WS_TABSTOP | WS_VSCROLL | WS_HSCROLL |
                                WS_BORDER | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT, {8,8,248,84});
            auto hint = control(11, L"STATIC", p->text.hint, SS_LEFT | SS_NOPREFIX, {8,88,248,116});
            auto ok = control(IDOK, L"BUTTON", p->text.select,
                              WS_TABSTOP | BS_DEFPUSHBUTTON, {66,120,154,138});
            auto cancel = control(IDCANCEL, L"BUTTON", p->text.cancel, WS_TABSTOP, {160,120,248,138});
            if (!list || !hint || !ok || !cancel || !SetTimer(h, 1, 500, nullptr)) {
                EndDialog(h, Failed);
                return TRUE;
            }
            SendMessageW(list, LB_SETHORIZONTALEXTENT, 3000, 0);
            for (auto &choice : p->choices)
                if (SendMessageW(list, LB_ADDSTRING, 0, LPARAM(choice.first.c_str())) < 0) {
                    EndDialog(h, Failed);
                    return TRUE;
                }
            ShowWindow(hint, SW_HIDE);
            SendMessageW(h, DM_SETDEFID, IDOK, 0);
            EnableWindow(ok, FALSE);
            SetFocus(list);
            return FALSE;
        }
        if (msg == WM_DESTROY) {
            KillTimer(h, 1);
            WTSUnRegisterSessionNotification(h);
        }
        if (suspended(msg,w) || msg == WM_CLOSE || (msg == WM_COMMAND && LOWORD(w) == IDCANCEL)) {
            EndDialog(h, Cancelled);
            if (msg == WM_QUERYENDSESSION) SetWindowLongPtrW(h, DWLP_MSGRESULT, TRUE);
            return TRUE;
        }
        if (msg != WM_COMMAND && !(msg == WM_TIMER && w == 1)) return FALSE;
        auto p = reinterpret_cast<Picker *>(GetWindowLongPtrW(h, DWLP_USER));
        auto index = size_t(SendDlgItemMessageW(h, 10, LB_GETCURSEL, 0, 0));
        bool valid = p && index < p->choices.size() && p->choices[index].second->valid();
        // Do not consume the candidate while the user repositions it.
        bool warn = valid && (!p->choices[index].second->visible() ||
                              !fullyDisplayed(p->choices[index].second->window));
        EnableWindow(GetDlgItem(h, IDOK), valid && !warn);
        auto label = GetDlgItem(h, 11);
        if (warn != bool(IsWindowVisible(label))) ShowWindow(label, warn ? SW_SHOWNA : SW_HIDE);
        if (msg == WM_COMMAND && valid && !warn && LOWORD(w) == IDOK) {
            p->chosen = p->choices[index].second;
            EndDialog(h, Ok);
        }
        return TRUE;
    }
    int show() {
        EnumWindows(enumerate, LPARAM(this));
        return select();
    }
    int select() {
        // Never invite a guess between identical overlapping windows.
        std::map<std::wstring, unsigned> counts;
        for (auto &entry : choices) ++counts[entry.first];
        choices.erase(std::remove_if(choices.begin(), choices.end(),
            [&](const auto &entry) { return counts.at(entry.first) > 1; }), choices.end());
        if (choices.empty()) return Refused;
        struct alignas(4) Dialog {
            DLGTEMPLATE view;
            WORD menu, cls, title, points;
            wchar_t face[9];
        } form{{WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_CENTER | DS_MODALFRAME | DS_SETFONT,
                0, 0, 0, 0, 256, 146}, 0, 0, 0, 9, L"Segoe UI"};
        auto result = DialogBoxIndirectParamW(GetModuleHandleW(nullptr), &form.view, nullptr, dialog, LPARAM(this));
        return result < 0 ? Failed : int(result);
    }
};

std::atomic_flag picking = ATOMIC_FLAG_INIT;
struct Registry {
    std::mutex mutex;
    std::map<uint64_t, Choice> picks;
    uint64_t nextChoice = 0;
    PTP_TIMER timer = CreateThreadpoolTimer(expire, this, nullptr);
    Registry() { if (!timer) winrt::throw_last_error(); }
    ~Registry() {
        SetThreadpoolTimer(timer, nullptr, 0, 0);
        WaitForThreadpoolTimerCallbacks(timer, TRUE);
        CloseThreadpoolTimer(timer);
    }
    // Cancelled picks must release the process and the WGC object even
    // if there is no next request. No timer runs when the list is empty.
    void schedule() {
        if (picks.empty()) {
            SetThreadpoolTimer(timer, nullptr, 0, 0);
        } else {
            LARGE_INTEGER due{};
            due.QuadPart = -10 * std::max<int64_t>(1, picks.begin()->second->expires - hhh_media_tick());
            FILETIME at{due.LowPart, DWORD(due.HighPart)};
            SetThreadpoolTimer(timer, &at, 0, 0);
        }
    }
    static void CALLBACK expire(PTP_CALLBACK_INSTANCE, void *context, PTP_TIMER) {
        auto &r = *static_cast<Registry *>(context);
        std::lock_guard lock(r.mutex);
        while (!r.picks.empty() && r.picks.begin()->second->expires <= hhh_media_tick())
            r.picks.erase(r.picks.begin());
        r.schedule();
    }
};
Registry &registry() {
    static Registry instance;
    return instance;
}

uint64_t remember(const Choice &choice) {
    auto &r = registry();
    std::lock_guard lock(r.mutex);
    if (r.picks.size() >= 32) return 0;
    choice->expires = hhh_media_tick() + 60000000;
    r.picks.emplace(++r.nextChoice, choice);
    r.schedule();
    return r.nextChoice;
}

// Point samples never blend masked and unmasked pixels. Every output
// pixel is written on every dispatch. No padding or old contents are read.
constexpr char maskShader[] = R"(
Texture2D<float4> source : register(t0);
RWTexture2D<float4> masked : register(u0);
cbuffer Geometry : register(b0) {
    uint2 content, size;
    uint count;
    uint4 rects[16];
};
[numthreads(16,16,1)]
void main(uint3 thread : SV_DispatchThreadID) {
    uint2 p = thread.xy;
    if (any(p >= size)) return;
    for (uint i = 0; i < count; i++) {
        if (all(p >= rects[i].xy) && all(p < rects[i].zw)) {
            masked[p] = float4(0,0,0,1);
            return;
        }
    }
    uint2 loc = ((2*p+1)*content)/(2*size);
    float4 color = source.Load(int3(loc, 0));
    masked[p] = float4(color.bgr, 1);
}
)";

struct Graphics {
    com_ptr<ID3D11Device> dev;
    com_ptr<ID3D11DeviceContext> context;
    com_ptr<ID3D11ComputeShader> shader;
    IDirect3DDevice direct{nullptr};
    com_ptr<ID3D11Texture2D> input, output, staging;
    com_ptr<ID3D11ShaderResourceView> srv;
    com_ptr<ID3D11UnorderedAccessView> uav;
    com_ptr<ID3D11Buffer> constants;
    Graphics() {
        constexpr D3D_FEATURE_LEVEL level = D3D_FEATURE_LEVEL_11_0;
        check_hresult(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, &level, 1, D3D11_SDK_VERSION,
            dev.put(), nullptr, context.put()));
        com_ptr<::IInspectable> object;
        check_hresult(CreateDirect3D11DeviceFromDXGIDevice(dev.as<IDXGIDevice>().get(), object.put()));
        direct = object.as<IDirect3DDevice>();
        com_ptr<ID3DBlob> compiled;
        check_hresult(D3DCompile(maskShader, sizeof maskShader - 1, nullptr, nullptr, nullptr,
                                 "main", "cs_5_0", 0, 0, compiled.put(), nullptr));
        check_hresult(dev->CreateComputeShader(compiled->GetBufferPointer(), compiled->GetBufferSize(),
                                                nullptr, shader.put()));
        context->CSSetShader(shader.get(), nullptr, 0);
    }
    void setup(SizeInt32 size, const Layout &layout) {
        struct Geometry {
            uint32_t sourceWidth, sourceHeight, width, height, count, unused[3], rects[16][4];
        } g{uint32_t(size.Width), uint32_t(size.Height), layout.width, layout.height, layout.count};
        memcpy(g.rects, layout.rects, sizeof g.rects);
        D3D11_SUBRESOURCE_DATA initial{&g};
        D3D11_BUFFER_DESC cb{sizeof g, D3D11_USAGE_IMMUTABLE, D3D11_BIND_CONSTANT_BUFFER};
        constants = nullptr;
        check_hresult(dev->CreateBuffer(&cb, &initial, constants.put()));
        auto buffer = constants.get();
        context->CSSetConstantBuffers(0, 1, &buffer);
        D3D11_TEXTURE2D_DESC desc{g.sourceWidth, g.sourceHeight, 1, 1,
            DXGI_FORMAT_B8G8R8A8_UNORM, {1,0}, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE};
        input = output = staging = nullptr;
        srv = nullptr;
        uav = nullptr;
        check_hresult(dev->CreateTexture2D(&desc, nullptr, input.put()));
        check_hresult(dev->CreateShaderResourceView(input.get(), nullptr, srv.put()));
        desc.Width = layout.width;
        desc.Height = layout.height;
        desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        desc.BindFlags = D3D11_BIND_UNORDERED_ACCESS;
        check_hresult(dev->CreateTexture2D(&desc, nullptr, output.put()));
        check_hresult(dev->CreateUnorderedAccessView(output.get(), nullptr, uav.put()));
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        check_hresult(dev->CreateTexture2D(&desc, nullptr, staging.put()));
    }
    void transfer(Direct3D11CaptureFrame frame, SizeInt32 size, const Layout &layout) {
        auto access = frame.Surface().as<::Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess>();
        com_ptr<ID3D11Texture2D> texture;
        check_hresult(access->GetInterface(IID_PPV_ARGS(texture.put())));
        D3D11_TEXTURE2D_DESC d{};
        texture->GetDesc(&d);
        if (d.Width < UINT(size.Width) || d.Height < UINT(size.Height) ||
            d.Format != DXGI_FORMAT_B8G8R8A8_UNORM) winrt::throw_hresult(E_INVALIDARG);
        // Copy the complete content only, into an exactly sized texture.
        D3D11_BOX region{0,0,0,UINT(size.Width),UINT(size.Height),1};
        context->CopySubresourceRegion(input.get(), 0, 0, 0, 0, texture.get(), 0, &region);
        frame.Close();
        auto source = srv.get();
        auto destination = uav.get();
        context->CSSetShaderResources(0, 1, &source);
        context->CSSetUnorderedAccessViews(0, 1, &destination, nullptr);
        context->Dispatch((layout.width + 15) / 16, (layout.height + 15) / 16, 1);
        ID3D11ShaderResourceView *clear = nullptr;
        ID3D11UnorderedAccessView *empty = nullptr;
        context->CSSetShaderResources(0, 1, &clear);
        context->CSSetUnorderedAccessViews(0, 1, &empty, nullptr);
        context->CopyResource(staging.get(), output.get());
    }
};

struct Mapped {
    Graphics &g;
    D3D11_MAPPED_SUBRESOURCE data{};
    explicit Mapped(Graphics &graphics) : g(graphics) {
        check_hresult(g.context->Map(g.staging.get(), 0, D3D11_MAP_READ, 0, &data));
        HRESULT status = g.dev->GetDeviceRemovedReason();
        if (FAILED(status)) {
            g.context->Unmap(g.staging.get(), 0);
            winrt::throw_hresult(status);
        }
    }
    ~Mapped() { g.context->Unmap(g.staging.get(), 0); }
};

// Capture calls run in a Windows service that can stop answering, as seen
// after a resume from standby. No caller may wait for it without a limit.
// A worker still held in such a call then owns its Track and the sink.
constexpr auto startLimit = std::chrono::seconds(10);
std::atomic_int heldTracks{0};

struct Track {
    Choice target;
    Config config;
    Sink sink;
    std::shared_ptr<winrt::handle> wake =
        std::make_shared<winrt::handle>(CreateEventW(nullptr, FALSE, FALSE, nullptr));
    std::atomic_bool stop{false};
    std::thread worker;
    std::promise<int64_t> started;
    std::atomic_bool settled{false};
    // The start is settled once: by the worker's answer or by its caller's
    // limit. The side that comes second must not touch the other's state.
    bool settle() { return !settled.exchange(true); }
    explicit Track(Choice item, Config c, Sink callbacks)
        : target(std::move(item)), config(c), sink(callbacks) {
        if (!*wake) winrt::throw_last_error();
    }
    void notify(uint32_t kind, int64_t code = 0) {
        sink.event(sink.ctx, kind, hhh_media_tick(), code);
    }
    void run();
};

// A software encoder may serve one normal recording alone. Do not
// silently add another full-rate stream under hardware session pressure.
struct NormalSlot {
    inline static std::mutex mutex;
    inline static unsigned count = 0;
    inline static bool software = false;
    bool held = false;
    void acquire(bool hardware) {
        std::lock_guard lock(mutex);
        if (count && (!hardware || software)) throw CodecError;
        ++count;
        software = !hardware;
        held = true;
    }
    void release() {
        std::lock_guard lock(mutex);
        if (held && --count == 0) software = false;
        held = false;
    }
    ~NormalSlot() { release(); }
};

// Preserve small edits between the old decimation points. Average each
// cell of the masked surface only for smart capture. Ignore row padding.
using Thumbnail = std::array<uint8_t, 160*90*4>;
void thumbnail(const uint8_t *pixels, uint32_t pitch, uint32_t width, uint32_t height,
               bool smart, Thumbnail &out) {
    for (uint32_t y = 0; y < 90; ++y) {
        uint32_t top = y * height / 90;
        uint32_t bottom = std::max(top + 1, (y+1) * height / 90);
        for (uint32_t x = 0; x < 160; ++x) {
            uint32_t left = x * width / 160;
            auto cell = &out[(160*y+x)*4];
            if (!smart) {
                memcpy(cell, pixels + top*pitch + left*4, 4);
                continue;
            }
            uint32_t right = std::max(left + 1, (x+1) * width / 160);
            uint32_t count = (right - left) * (bottom - top);
            uint32_t b = 0, g = 0, r = 0;
            for (uint32_t j = top; j < bottom; ++j) {
                auto row = pixels + j*pitch;
                for (uint32_t i = left; i < right; ++i) {
                    b += row[4*i];
                    g += row[4*i+1];
                    r += row[4*i+2];
                }
            }
            cell[0] = uint8_t((b + count/2) / count);
            cell[1] = uint8_t((g + count/2) / count);
            cell[2] = uint8_t((r + count/2) / count);
            cell[3] = 255;
        }
    }
}

// Real samples only. A single late compositor update should not shift
// every subsequent deadline. Bound catch-up to one frame and never
// accumulate an encoding backlog across a prolonged gap.
int64_t nextDue(int64_t next, int64_t tick, int64_t interval, bool stills) {
    if (stills || !next || tick > next + 2*interval) return tick + interval;
    return std::max(next + interval, tick);
}

#ifdef HHH_CAPTURE_TEST
std::atomic_int encoderStarts{0};
#endif

struct Pipeline {
    NormalSlot slot;
    Track &track;
    SessionGuard &session;
    Sink &sink;
    Layout layout{};
    std::unique_ptr<hhh_enc, decltype(&hhh_enc_free)> encoder{nullptr, hhh_enc_free};
    bool formatted = false;
    int64_t measured = -1, heldPts = -1, due = 0, next = 0;
    // A window need not repaint after the final edit. Reuse the already
    // masked staging surface only until the next frame or a real boundary.
    int64_t imagePts = -1, imageDue = 0, lastImage = -1;
    std::vector<uint8_t> held;
    Thumbnail thumb{};
    Pipeline(Track &t, SessionGuard &guard) : track(t), session(guard), sink(t.sink) {}
    bool admitted() const {
        return !track.stop && track.target->ready() && session.valid();
    }
    static int emit(void *ctx, const uint8_t *data, size_t len, int64_t pts, int64_t, int key) {
        auto &self = *static_cast<Pipeline *>(ctx);
        if (!self.admitted()) return 1;
        auto &s = self.sink;
        if (!self.formatted) {
            std::array<uint8_t, 65536> avcc;
            auto enc = self.encoder.get();
            size_t n = hhh_enc_avcc(enc, avcc.data(), avcc.size());
            if (!n || n > avcc.size()) return 1;
            s.format(s.ctx, avcc.data(), n, self.layout.width, self.layout.height, hhh_enc_hardware(enc));
            if (!self.admitted()) return 1;
            self.formatted = true;
        }
        s.sample(s.ctx, pts, key, data, len);
        return 0;
    }
    void encode(const uint8_t *pixels, uint32_t pitch, int64_t pts, bool key) {
        if (!encoder || !admitted()) return;
        if (hhh_enc_bgra(encoder.get(), pixels, pitch, pts, track.config.video_interval_us, key, emit, this)) {
            if (!admitted()) return;
            track.notify(EncoderFailure);
            throw CodecError;
        }
    }
    void apply(uint32_t flags, const uint8_t *pixels = nullptr, uint32_t pitch = 0, int64_t pts = 0) {
        bool key = (flags & Key) || track.config.stills;
        if (flags & DropHeld) heldPts = -1;
        uint32_t row = layout.width * 4;
        if ((flags & EmitHeld) && heldPts >= 0) {
            encode(held.data(), row, heldPts, key);
            heldPts = -1;
        }
        if (pixels && (flags & Adopt)) encode(pixels, pitch, pts, key);
        if (pixels && (flags & Hold)) {
            held.resize(size_t(row)*layout.height);
            for (uint32_t y = 0; y < layout.height; ++y)
                memcpy(&held[y*row], pixels + y*pitch, row);
            heldPts = pts;
            due = hhh_media_tick() + track.config.confirm_us;
        }
    }
    void end(bool lost) {
        if (!lost && admitted()) {
            apply(sink.confirm(sink.ctx, 1));
            if (encoder && hhh_enc_finish(encoder.get(), emit, this) && admitted()) throw CodecError;
        }
        heldPts = measured = imagePts = lastImage = -1;
        next = 0;
        encoder.reset();
        slot.release();
        formatted = false;
        track.notify(lost ? SignalLost : Boundary);
    }
    void setup(Graphics &g, SizeInt32 size) {
        if (!sink.layout(sink.ctx, size.Width, size.Height, &layout) || layout.count > 16) throw TargetGone;
        g.setup(size, layout);
        if (!track.config.video_interval_us) return;
#ifdef HHH_CAPTURE_TEST
        ++encoderStarts;
#endif
        auto bitrate = std::clamp(layout.width * layout.height * 5u, 1000000u, 12000000u);
        encoder.reset(hhh_enc_new(layout.width, layout.height, 30, bitrate, track.config.stills ? 1 : 60));
        if (!encoder) throw CodecError;
        if (!track.config.stills) slot.acquire(hhh_enc_hardware(encoder.get()) != 0);
    }
    void image(const uint8_t *pixels, uint32_t pitch, int64_t pts) {
        if (!admitted()) return;
        thumbnail(pixels, pitch, layout.width, layout.height, true, thumb);
        lastImage = pts;
        if (admitted() && sink.inspect_image(sink.ctx, pts, thumb.data(), thumb.size()) && admitted())
            sink.image_pixels(sink.ctx, pts, pixels, layout.width, layout.height, pitch);
        if (!track.config.video_interval_us) formatted = true;
    }
    void imageIdle(Graphics &g) {
        if (imagePts < 0 || hhh_media_tick() < imageDue || !admitted()) return;
        auto pts = imagePts;
        imagePts = -1;
        Mapped surface(g);
        image(static_cast<const uint8_t *>(surface.data.pData), surface.data.RowPitch, pts);
    }
    void process(Graphics &g, Direct3D11CaptureFrame frame, SizeInt32 size) {
        int64_t tick = frame.SystemRelativeTime().count()/10;
        auto interval = track.config.frame_interval_us;
        imagePts = -1;
        bool early = tick < next - (track.config.stills ? 9000 : 2000);
        if (early && !track.config.images) {
            frame.Close();
            return;
        }
        auto pts = sink.arrive(sink.ctx, tick);
        if (pts < 0) {
            if (track.config.images) track.notify(ImageUnmeasured);
            frame.Close();
            return;
        }
        if (!early) next = nextDue(next, tick, interval, track.config.stills);
        g.transfer(frame, size, layout);
        // Rate-limit selection independently of the video sampler. An
        // unmeasured frame must invalidate any earlier pending edit, but
        // remains available for one final measurement if WGC goes quiet.
        constexpr int64_t imageCheck = 250000;
        if (track.config.images && lastImage >= 0 && pts - lastImage < imageCheck) {
            track.notify(ImageUnmeasured);
            imagePts = pts;
            imageDue = hhh_media_tick() + imageCheck;
            if (early) return;
        }
        Mapped surface(g);
        auto pixels = static_cast<const uint8_t *>(surface.data.pData);
        uint32_t pitch = surface.data.RowPitch;
        bool measure = !early && track.config.video_interval_us &&
            (measured < 0 || pts - measured >= track.config.measure_us);
        if (measure) {
            // Interval mode has a minimum one-second cadence (sampler::Mode).
            bool smart = track.config.stills && track.config.video_interval_us < 1'000'000;
            thumbnail(pixels, pitch, layout.width, layout.height, smart, thumb);
            measured = pts;
        }
        // Transfer and Map can stall across a lock, revoke or stop. Do
        // not update the Rust sampler with pixels if admission changed.
        if (!admitted()) return;
        if (!early && track.config.video_interval_us) {
            auto flags = sink.decide(sink.ctx, pts, measure ? thumb.data() : nullptr, measure ? thumb.size() : 0);
            apply(flags, pixels, pitch, pts);
        }
        if (track.config.images && imagePts < 0) image(pixels, pitch, pts);
    }
};

#ifdef HHH_CAPTURE_TEST
void (*beforeSession)() = nullptr;
std::atomic_int capturesStarted{0};
#endif
// A bare HRESULT would fall through Track's catch-all as E_FAIL. Preserve
// the actual timeout even if setup alone consumed the first-frame budget.
void checkStartDeadline(bool live, int64_t deadline) {
    if (!live && hhh_media_tick() > deadline)
        winrt::throw_hresult(HRESULT_FROM_WIN32(ERROR_TIMEOUT));
}

// No caller or Rust context is held in the pool callback. At most the two
// WGC buffers, one mapped output and one smart candidate can be pending.
struct Source {
    Direct3D11CaptureFramePool pool{nullptr};
    GraphicsCaptureSession session{nullptr};
    Direct3D11CaptureFramePool::FrameArrived_revoker arrival;
    static constexpr auto format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
    Source(Graphics &g, SizeInt32 size, Track &track, bool live, int64_t deadline) {
        pool = Direct3D11CaptureFramePool::CreateFreeThreaded(g.direct, format, 2, size);
        arrival = pool.FrameArrived(winrt::auto_revoke, [wake = track.wake](auto&&, auto&&) {
            SetEvent(wake->get());
        });
#ifdef HHH_CAPTURE_TEST
        if (beforeSession) beforeSession();
#endif
        session = pool.CreateCaptureSession(track.target->item);
        // The answer can come after the caller gave up and the person was
        // told that this window is not recorded. Never start capturing it.
        if (track.stop || (!live && track.settled)) throw Paused;
        if (auto pointer = session.try_as<IGraphicsCaptureSession2>()) pointer.IsCursorCaptureEnabled(false);
        if (auto extra = session.try_as<IGraphicsCaptureSession6>()) extra.IncludeSecondaryWindows(false);
        if (auto timing = session.try_as<IGraphicsCaptureSession5>()) {
            // Keep accepting the newest frame on earlier systems too.
            // WGC rounds intervals up to compositor ticks. Request twice the
            // target cadence, then cap on QPC before any readback.
            auto interval = std::min<int64_t>(track.config.frame_interval_us / 2, 125000);
            timing.MinUpdateInterval(std::chrono::microseconds(interval));
        }
        checkStartDeadline(live, deadline);
#ifdef HHH_CAPTURE_TEST
        ++capturesStarted;
#endif
        session.StartCapture();
    }
    ~Source() {
        arrival.revoke();
        try { session.Close(); } catch (...) {}
        try { pool.Close(); } catch (...) {}
    }
    Direct3D11CaptureFrame latest(Track &track) {
        auto frame = pool.TryGetNextFrame();
        if (frame) {
            if (auto newer = pool.TryGetNextFrame()) {
                frame.Close();
                track.notify(Stale);
                return newer;
            }
        }
        return frame;
    }
};

void Track::run() {
    int64_t outcome = 0;
    bool live = false;
    try {
        Apartment apartment;
        SessionGuard guard;
        if (!guard.valid()) throw Paused;
        if (target->pending && !target->pending->finish()) throw Paused;
        target->pending.reset();
        if (!target->ready()) throw TargetGone;
        auto deadline = hhh_media_tick() + 5000000;
        for (int attempt = 0; !stop; ++attempt) {
            try {
                auto size = target->item.Size();
                if (size.Width < 2 || size.Height < 2) throw TargetGone;
                Graphics graphics;
                Pipeline pipe(*this, guard);
                pipe.setup(graphics, size);
                if (stop) break;
                if (!guard.valid()) throw Paused;
                if (!target->ready()) throw TargetGone;
                Source source(graphics, size, *this, live, deadline);
                bool lost = false;
                UINT imageDpi = 0;
                int64_t after = 0, lastFrame = hhh_media_tick();
                while (!stop) {
                    HANDLE event = wake->get();
                    auto result = MsgWaitForMultipleObjectsEx(1, &event, 100, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                    if (result == WAIT_FAILED) winrt::throw_last_error();
                    if (stop) break;
                    if (!guard.valid()) throw Paused;
                    if (!target->valid()) throw TargetGone;
                    checkStartDeadline(live, deadline);
                    auto frame = source.latest(*this);
                    if (!target->ready()) {
                        if (frame) frame.Close();
                        if (*target->closed) throw TargetGone;
                        if (!lost) pipe.end(true);
                        lost = true;
                        after = hhh_media_tick();
                        continue;
                    }
                    if (config.images) {
                        // A scale change need not change the frame size.
                        UINT dpi = GetDpiForWindow(target->window);
                        if (!dpi) throw TargetGone;
                        if (imageDpi && imageDpi != dpi) {
                            pipe.imagePts = pipe.lastImage = -1;
                            notify(ImageReset);
                        }
                        imageDpi = dpi;
                    }
                    if (!frame) {
                        if (pipe.heldPts >= 0 && hhh_media_tick() >= pipe.due)
                            pipe.apply(sink.confirm(sink.ctx, 0));
                        check_hresult(graphics.dev->GetDeviceRemovedReason());
                        // WGC may remain silent while a window is stationary. The target,
                        // desktop, device, DPI and approval are still checked every pass.
                        // Keep both the masked reference and any candidate while idle.
                        if (!lost && live && config.images) pipe.imageIdle(graphics);
                        bool pending = !lost && live && config.images && pipe.admitted() &&
                            sink.image_idle(sink.ctx);
                        if (!lost && live && !pending && hhh_media_tick() - lastFrame > 5000000) {
                            pipe.end(true);
                            lost = true;
                            after = hhh_media_tick();
                        }
                        continue;
                    }
                    auto content = frame.ContentSize();
                    if (content.Width < 2 || content.Height < 2) {
                        frame.Close();
                        if (!lost) pipe.end(true);
                        lost = true;
                        continue;
                    }
                    if (content.Width != size.Width || content.Height != size.Height) {
                        frame.Close();
                        notify(Resize);
                        if (!lost) pipe.end(false);
                        size = content;
                        source.pool.Recreate(graphics.direct, Source::format, 2, size);
                        lost = true;
                        continue;
                    }
                    if (frame.SystemRelativeTime().count()/10 <= after) { frame.Close(); continue; }
                    if (lost) {
                        pipe.setup(graphics, size);
                        lost = false;
                    }
                    lastFrame = hhh_media_tick();
                    pipe.process(graphics, frame, size);
                    // Require a video sample or an images-only masked baseline.
                    if (!live && pipe.formatted) {
                        if (!settle()) { stop = true; break; }
                        started.set_value(0);
                        live = true;
                    }
                }
            } catch (const winrt::hresult_error &e) {
                if (attempt || (e.code() != DXGI_ERROR_DEVICE_REMOVED &&
                                e.code() != DXGI_ERROR_DEVICE_RESET)) throw;
                if (!guard.valid()) throw Paused;
                if (!target->valid()) throw TargetGone;
                notify(SignalLost); // retry exactly this item once
            }
        }
    } catch (StopCode code) {
        outcome = code;
    } catch (const winrt::hresult_error &e) {
        outcome = e.code() == E_ACCESSDENIED ? int64_t(Permission) : int64_t(e.code());
    } catch (...) {
        outcome = E_FAIL;
    }
    if (!live) {
        if (settle()) {
            started.set_value(outcome ? outcome : E_FAIL);
        } else {
            sink.release(sink.ctx);
            delete this;
            --heldTracks;
        }
    } else {
        if (!stop) notify(Stopped, outcome);
        sink.release(sink.ctx);
    }
}
} // namespace

extern "C" int hhh_media_supported() noexcept {
    try {
        Apartment apartment;
        return GraphicsCaptureSession::IsSupported() && factory();
    } catch (...) { return 0; }
}

// Use the handle kept from the selection. Never use the WGC display name
// (it may be a document title), the executable path, or the leaf filename.
static size_t productName(HANDLE process, uint8_t *out, size_t capacity) {
    wchar_t path[1024]{};
    DWORD length = ARRAYSIZE(path);
    if (!QueryFullProcessImageNameW(process, 0, path, &length) ||
        length < 3 || path[1] != L':' || path[2] != L'\\') return 0;
    wchar_t root[]{path[0], L':', L'\\', 0};
    if (GetDriveTypeW(root) != DRIVE_FIXED) return 0;
    DWORD ignored{};
    DWORD n = GetFileVersionInfoSizeW(path, &ignored);
    if (!n || n > 1024 * 1024) return 0;
    std::vector<BYTE> data(n);
    if (!GetFileVersionInfoW(path, 0, n, data.data())) return 0;
    void *value{};
    UINT bytes{};
    if (!VerQueryValueW(data.data(), L"\\VarFileInfo\\Translation", &value, &bytes) ||
        !value || bytes < 2 * sizeof(WORD)) return 0;
    auto lang = static_cast<const WORD *>(value);
    wchar_t key[64]{};
    if (swprintf_s(key, ARRAYSIZE(key), L"\\StringFileInfo\\%04x%04x\\ProductName",
                   unsigned(lang[0]), unsigned(lang[1])) < 0) return 0;
    UINT chars{};
    if (!VerQueryValueW(data.data(), key, &value, &chars) || !value ||
        chars <= 1 || chars > capacity + 1) return 0;
    const auto *text = static_cast<const wchar_t *>(value);
    if (text[chars - 1] != 0) return 0;
    return WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, text, int(chars - 1),
                               reinterpret_cast<char *>(out), int(capacity), nullptr, nullptr);
}

extern "C" int hhh_media_pick(const char *const *excluded, size_t count, const PickerText *text,
                               uint64_t *token, uint8_t *app, size_t capacity, size_t *written) noexcept {
    if (picking.test_and_set()) return Busy;
    struct Done { ~Done() { picking.clear(); } } done;
    try {
        Apartment apartment;
        if (!GraphicsCaptureSession::IsSupported()) return Unsupported;
        if (!unlocked()) return Refused;
        Picker picker{*text};
        for (size_t i = 0; i < count; ++i) picker.excluded.emplace_back(winrt::to_hstring(excluded[i]));
        auto pending = std::make_unique<PendingSession>();
        auto result = picker.show();
        if (result != Ok) return result;
        if (!picker.chosen || !picker.chosen->ready() || !unlocked()) return Refused;
        try { *written = productName(picker.chosen->process.get(), app, capacity); }
        catch (...) { *written = 0; }
        if (!picker.chosen->ready() || !unlocked()) return Refused;
        picker.chosen->pending = std::move(pending);
        *token = remember(picker.chosen);
        return *token ? Ok : Busy;
    } catch (...) { return Failed; }
}

extern "C" void hhh_media_discard(uint64_t token) noexcept {
    // PendingSession may join its observer. Release the registry lock first.
    Choice unused;
    auto &r = registry();
    {
        std::lock_guard lock(r.mutex);
        auto entry = r.picks.extract(token);
        if (entry.empty()) return;
        unused = std::move(entry.mapped());
        r.schedule();
    }
}

extern "C" void *hhh_media_start(uint64_t token, const Config *config, const Sink *sink,
                                  int *status, int64_t *code) noexcept {
    *status = Failed;
    *code = 0;
    try {
        Choice choice;
        {
            auto &r = registry();
            std::lock_guard lock(r.mutex);
            auto entry = r.picks.extract(token);
            r.schedule();
            if (entry.empty() || entry.mapped()->expires < hhh_media_tick()) {
                *status = Expired;
                return nullptr;
            }
            choice = std::move(entry.mapped());
        }
        // Do not pile up workers while Windows still holds an earlier one.
        if (heldTracks) {
            *status = Blocked;
            return nullptr;
        }
        auto track = std::make_unique<Track>(std::move(choice), *config, *sink);
        auto started = track->started.get_future();
        track->worker = std::thread(&Track::run, track.get());
        if (started.wait_for(startLimit) == std::future_status::timeout) {
            // Take the thread first: a settled worker may delete the Track.
            auto worker = std::move(track->worker);
            ++heldTracks;
            if (track->settle()) {
                track.release();
                worker.detach();
                *status = Blocked;
                *code = HRESULT_FROM_WIN32(ERROR_TIMEOUT); // the sink is still in use
                return nullptr;
            }
            --heldTracks;
            track->worker = std::move(worker);
        }
        *code = started.get();
        if (*code) {
            track->worker.join();
            if (*code == Permission || *code == TargetGone || *code == Paused) *status = Refused;
            return nullptr;
        }
        *status = Ok;
        return track.release();
    } catch (...) { return nullptr; }
}

extern "C" void hhh_media_stop(void *handle) noexcept {
    std::unique_ptr<Track> track(static_cast<Track *>(handle));
    track->stop = true;
    SetEvent(track->wake->get());
    track->worker.join();
}
