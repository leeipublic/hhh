// Standalone, interactive Windows test. Build instead of capture.cpp and
// link codec.cpp. The only accepted targets belong to our synthetic child.
// Run without arguments for the lifecycle checks. For a throughput run,
// use "normal 1800" or "stills 1800". The latter exercises smart-mode
// pacing/keyframes with every candidate adopted, not the Rust classifier.
// "guard" tests downsampling and a hidden session observer without capture.
// "four N" runs four 1080p tracks, "4k N" runs two UHD tracks for N seconds.
// "4k-layered N" compares DWM layered backing with ordinary GDI paint.
// "coverage 3" tests refusal and per-track stop. It never counts as a UHD run.
// "blocked" holds the call that connects to Windows capture, as seen after a
// resume from standby. It needs no working capture service.
// "slow-start 3" delays setup past the first-frame limit.
// No screenshots, video files or desktop contents are exported.
#define HHH_CAPTURE_TEST
#include "capture.cpp"
#include <cstdio>

namespace {
int samplerChecks() {
    constexpr uint32_t width=320, height=180, pitch=width*4+8;
    std::vector<uint8_t> pixels(pitch*height, 255);
    for (uint32_t y = 0; y < height; ++y)
        memset(pixels.data()+y*pitch, 0, width*4);
    pixels[(height-1)*pitch+(width-1)*4+2] = 255;
    Thumbnail thumb{};
    thumbnail(pixels.data(), pitch, width, height, false, thumb);
    if (thumb[thumb.size()-2] != 0) return 21;
    thumbnail(pixels.data(), pitch, width, height, true, thumb);
    for (size_t i = 0; i < thumb.size(); i+=4) {
        if (thumb[i] || thumb[i+1] || thumb[i+2] != (i+4 == thumb.size() ? 64 : 0) ||
            thumb[i+3] != 255) return 22;
    }
    thumbnail(pixels.data(), pitch, 2, 2, true, thumb);
    for (size_t i = 0; i < thumb.size(); i+=4)
        if (thumb[i] || thumb[i+1] || thumb[i+2]) return 23;
    if (nextDue(100000, 135000, 33333, false) != 135000 ||
        nextDue(135000, 156000, 33333, false) != 168333 ||
        nextDue(100000, 900000, 33333, false) != 933333 ||
        nextDue(100000, 135000, 250000, true) != 385000) return 24;
    printf("Masked smart thumbnail, row padding, tiny surface, cadence OK\n");
    return 0;
}
int guardChecks() {
    // Adjacent displays with a negative origin cover the entire window.
    // Moving one display down leaves a hole in the virtual desktop.
    Uncovered spanning({-720, 0, 640, 900}), hole({-720, 0, 640, 900});
    RECT left{-1920, 0, 0, 1080};
    if (!spanning.region || !spanning.subtract(left) || !spanning.subtract({0, 0, 3840, 2160}) ||
        !spanning.empty() || !hole.region || !hole.subtract(left) ||
        !hole.subtract({0, 140, 3840, 2300}) || hole.empty()) return 25;
    printf("Display coverage: negative origin, spanning displays and desktop gap OK\n");
    // Simulate missed suspend/lock by delivering only a resume/unlock.
    // No OS state is changed and no capture item is created.
    struct Input { UINT msg; WPARAM param; };
    const Input cases[] = {
        {WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK},
        {WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK},
        {WM_WTSSESSION_CHANGE, WTS_CONSOLE_DISCONNECT},
        {WM_WTSSESSION_CHANGE, WTS_REMOTE_CONNECT},
        {WM_POWERBROADCAST, PBT_APMSUSPEND},
        {WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC},
        {WM_POWERBROADCAST, PBT_APMRESUMESUSPEND},
        {WM_POWERBROADCAST, PBT_APMRESUMECRITICAL},
        {WM_QUERYENDSESSION, 0},
        {WM_ENDSESSION, TRUE},
    };
    for (auto input : cases) {
        SessionGuard guard;
        if (!PostMessageW(guard.window, WM_POWERBROADCAST, PBT_APMPOWERSTATUSCHANGE, 0) ||
            !guard.valid()) return 14;
        if (!PostMessageW(guard.window, input.msg, input.param, 0) || guard.valid()) return 15;
        if (!PostMessageW(guard.window, WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK, 0) ||
            guard.valid()) return 16;
    }
    // Revoke capture on our hidden, top-level test window. Even if
    // the owner clears affinity, this exact target must stay cancelled.
    SessionGuard observer;
    Target target(observer.window);
    target.pid = GetCurrentProcessId();
    target.process.attach(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, target.pid));
    FILETIME other{};
    if (!target.process || !GetProcessTimes(target.process.get(), &target.born, &other, &other, &other) ||
        !target.valid()) return 18;
    if (!SetWindowDisplayAffinity(observer.window, WDA_MONITOR) || target.valid()) return 19;
    if (!SetWindowDisplayAffinity(observer.window, WDA_NONE) || target.valid()) return 20;
    printf("Session guard: %zu interruption cases, affinity change, no automatic resume\n", std::size(cases));
    return 0;
}
int seconds = 0;
bool stills = false, four = false, uhd = false, layered = false, coverage = false, blocked = false;
constexpr wchar_t testClass[] = L"hhh.native.capture.synthetic";
LRESULT CALLBACK draw(HWND h, UINT msg, WPARAM w, LPARAM l) {
    switch (msg) {
    case WM_TIMER:
        InvalidateRect(h, nullptr, FALSE);
        return 0;
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(h, &ps);
        auto index = unsigned(GetWindowLongPtrW(h, GWLP_USERDATA));
        HBRUSH color = CreateSolidBrush(RGB(index==1?255:0,index==2?255:0,index==3?255:0));
        FillRect(dc, &ps.rcPaint, color);
        DeleteObject(color);
        wchar_t label[80];
        static unsigned counter[4]{};
        swprintf_s(label, L"Window %u    %llu ms    #%u", index, GetTickCount64(), ++counter[index]);
        TextOutW(dc, 10, 10, label, int(wcslen(label)));
        EndPaint(h, &ps);
        return 0;
    }
    case WM_CLOSE:
        DestroyWindow(h);
        return 0;
    }
    return DefWindowProcW(h, msg, w, l);
}
int windows() {
    WNDCLASSW cls{};
    cls.lpfnWndProc = draw;
    cls.hInstance = GetModuleHandleW(nullptr);
    cls.lpszClassName = testClass;
    if (!RegisterClassW(&cls)) return 1;
    // Cover first so the synthetic stack stays behind other applications.
    const wchar_t *titles[] = {L"One", L"Two", L"Four", L"Five"};
    for (int i=-1; i<(four ? 4 : 2); ++i) {
        int id = i<0 ? 3 : 1+i%2;
        bool large = seconds && i>=0;
        // Fit a full-size synthetic window exactly on a matching primary
        // display. Keep the distinct, overlapping small lifecycle fixtures.
        int x = large ? 0 : 40+(id==1?0:id==2?430:200);
        int y = large ? 0 : 70;
        auto h = CreateWindowExW(large && layered ? WS_EX_LAYERED : 0, testClass,
            i<0 ? L"Cover" : titles[i], WS_POPUP, x, y,
            large ? (uhd ? 3840 : 1920) : 640, large ? (uhd ? 2160 : 1080) : 360,
            nullptr, nullptr, cls.hInstance, nullptr);
        if (!h) return 2;
        if (large && layered && !SetLayeredWindowAttributes(h, 0, 255, LWA_ALPHA)) return 2;
        SetWindowLongPtrW(h, GWLP_USERDATA, id);
        SetTimer(h, 1, 15, nullptr);
        SetWindowPos(h, HWND_BOTTOM, 0,0,0,0, SWP_SHOWWINDOW|SWP_NOACTIVATE|SWP_NOMOVE|SWP_NOSIZE);
    }
    SetTimer(nullptr, 0, 30000+seconds*1000, [](HWND, UINT, UINT_PTR, DWORD){ PostQuitMessage(0); });
    MSG msg;
    while (GetMessageW(&msg,nullptr,0,0)>0) DispatchMessageW(&msg);
    return 0;
}

struct Stats {
    int id;
    std::atomic_int thumbs{}, samples{}, bad{}, stops{}, releases{}, resizes{}, gaps{}, images{};
    int hw = -1;
    int startStatus = Failed;
    int64_t startCode = 0, stopCode = 0;
    uint64_t maskErrors{}, forbiddenBlue{}, blackInside{}, blackOutside{}, other{};
    std::array<bool,160*90> outside{};
    void locate(HWND h) {
        RECT r{};
        if (!GetWindowRect(h, &r)) { ++bad; return; }
        for (LONG y=0; y<90; ++y) {
            for (LONG x=0; x<160; ++x) {
                POINT p{r.left+x*(r.right-r.left)/160, r.top+y*(r.bottom-r.top)/90};
                outside[y*160+x] = !MonitorFromPoint(p, MONITOR_DEFAULTTONULL);
            }
        }
    }
    std::unique_ptr<hhh_dec, decltype(&hhh_dec_free)> decoder{nullptr, hhh_dec_free};
    unsigned decoded = 0;
    void inspect(int64_t pts, int key, const uint8_t *data, size_t n) {
        auto dec = decoder.get();
        if (!dec || hhh_dec_decode(dec,data,n,pts,33333,key,1)) { ++bad; return; }
        uint32_t w{},h{};
        auto pixels = hhh_dec_bgra(dec,&w,&h);
        if (!pixels) { ++bad; return; }
        for (unsigned y = 0; y < h; ++y) {
            for (unsigned x = 0; x < w; ++x) {
                auto p = pixels + 4*(x+w*y);
                // No blue cover in either stream. Leave compression
                // tolerance around text and around the mask border.
                if (p[0] > 160 && p[1] < 80 && p[2] < 80) ++bad;
                if (x > w/4+8 && x < w*3/4-8 && y > h/4+8 && y < h*3/4-8 &&
                    (p[0] > 24 || p[1] > 24 || p[2] > 24)) ++bad;
            }
        }
        ++decoded;
    }
    std::vector<int64_t> times;
    std::atomic_int replaced{}, formatErrors{};
    std::atomic_uint64_t bytes{};
    explicit Stats(int index) : id(index) { times.reserve(size_t(seconds+20)*35); }
    Sink callbacks() {
        return {this,
            [](void *, int64_t tick){return tick;},
            [](void *, uint32_t w, uint32_t h, Layout *out) {
                *out = {w,h,1,{{w/4,h/4,w*3/4,h*3/4}}};
                return 1;
            },
            [](void *ctx, int64_t, const uint8_t *pixels, size_t n)->uint32_t {
                auto &s = *static_cast<Stats *>(ctx);
                if (!pixels && !n) return Adopt;
                if (n != 160*90*4) { ++s.bad; return 0; }
                for (size_t i=0; i<n; i+=4) {
                    size_t x = (i/4)%160, y = i/640;
                    if (x > 43 && x < 117 && y > 25 && y < 65) {
                        if (pixels[i] || pixels[i+1] || pixels[i+2]) { ++s.maskErrors; ++s.bad; }
                    } else if (y > 15 && (x<30 || x>130 || y>=80)) {
                        if (!(pixels[i] || pixels[i+s.id] || pixels[i+3-s.id] < 250)) continue;
                        ++s.bad;
                        if (!pixels[i] && !pixels[i+1] && !pixels[i+2]) {
                            if (s.outside[i/4]) ++s.blackOutside;
                            else ++s.blackInside;
                        } else if (pixels[i]>160 && pixels[i+1]<80 && pixels[i+2]<80) {
                            ++s.forbiddenBlue;
                        } else ++s.other;
                    }
                }
                ++s.thumbs;
                return Adopt;
            },
            [](void *,int)->uint32_t{return 0;},
            [](void *ctx,const uint8_t *config,size_t n,uint32_t w,uint32_t h,int hw) {
                auto &s = *static_cast<Stats *>(ctx);
                s.hw = hw;
                if (!seconds) s.decoder.reset(hhh_dec_new(config,n));
                if (seconds && (w != (uhd ? 3840 : 1920) || h != (uhd ? 2160 : 1080))) ++s.formatErrors;
            },
            [](void *ctx,int64_t pts,int key,const uint8_t *data,size_t len) {
                auto &s = *static_cast<Stats *>(ctx);
                if ((!s.times.empty() && pts <= s.times.back()) || (stills && !key)) ++s.formatErrors;
                if (!seconds) s.inspect(pts,key,data,len);
                s.times.push_back(pts);
                s.bytes += len;
                ++s.samples;
            },
            [](void *ctx,uint32_t k,int64_t,int64_t code) {
                auto &s = *static_cast<Stats *>(ctx);
                if (k == Stopped) { s.stopCode = code; ++s.stops; printf("end %d %lld\n",s.id,code); }
                if (k == Stale) ++s.replaced;
                if (k == Resize) ++s.resizes;
                if (k == SignalLost) ++s.gaps;
            },
            [](void *ctx) { ++static_cast<Stats *>(ctx)->releases; },
            [](void *ctx, int64_t, const uint8_t *pixels, size_t n) {
                auto &s = *static_cast<Stats *>(ctx);
                if (!pixels || n != 160*90*4) { ++s.bad; return 0; }
                auto center = pixels + (45*160+80)*4;
                if (center[0] || center[1] || center[2]) ++s.bad;
                ++s.thumbs;
                return 1;
            },
            [](void *ctx, int64_t, const uint8_t *pixels, uint32_t w, uint32_t h, size_t pitch) {
                auto &s = *static_cast<Stats *>(ctx);
                if (!pixels || pitch < w * 4 || !w || !h) { ++s.bad; return; }
                auto center = pixels + h/2*pitch + w/2*4;
                if (center[0] || center[1] || center[2]) ++s.bad;
                ++s.images;
            },
            [](void *) { return 0; }};
    }
    bool ok() {
        printf("id=%d thumbs=%d samples=%d bad=%d stopped=%d freed=%d resize=%d gaps=%d hw=%d\n",
            id,thumbs.load(),samples.load(),bad.load(),stops.load(),releases.load(),resizes.load(),gaps.load(),hw);
        printf("id=%d replaced=%d format_errors=%d bytes=%llu\n",
               id, replaced.load(), formatErrors.load(), bytes.load());
        printf("id=%d mask_error=%llu forbidden_blue=%llu black_inside=%llu black_outside=%llu other=%llu\n",
               id, maskErrors, forbiddenBlue, blackInside, blackOutside, other);
        if (!seconds) printf("id=%d decoded=%u\n",id,decoded);
        return (seconds || decoded == unsigned(samples.load())) && thumbs > 5 && samples > 5 && bad == 0 && releases == 1 && !formatErrors;
    }
};
struct Child {
    PROCESS_INFORMATION info{};
    ~Child() {
        if (info.hProcess) {
            TerminateProcess(info.hProcess,0);
            CloseHandle(info.hThread);
            CloseHandle(info.hProcess);
        }
    }
    HWND find(const wchar_t *name) {
        HWND h = nullptr;
        while ((h=FindWindowExW(nullptr,h,testClass,name)) != nullptr) {
            DWORD pid{};
            GetWindowThreadProcessId(h,&pid);
            if (pid == info.dwProcessId) return h;
        }
        return nullptr;
    }
};
// Operate only on this thread's own synthetic list. Never enumerate
// personal titles or select a window outside our child process.
thread_local Picker *testing = nullptr;
void CALLBACK selectSynthetic(HWND, UINT, UINT_PTR, DWORD) {
    HWND dialog = GetActiveWindow();
    if (!dialog || !testing || reinterpret_cast<Picker *>(GetWindowLongPtrW(dialog,DWLP_USER)) != testing) return;
    auto list = GetDlgItem(dialog,10);
    SendMessageW(list,LB_SETCURSEL,0,0);
    SendMessageW(dialog,WM_COMMAND,MAKEWPARAM(10,LBN_SELCHANGE),LPARAM(list));
    // Exercise the same labels and tab order without sending keyboard
    // events to any other window. The selected synthetic target must be valid.
    auto same = [](HWND h, const wchar_t *expected) {
        wchar_t actual[128]{};
        return GetWindowTextW(h, actual, ARRAYSIZE(actual)) && !wcscmp(expected, actual);
    };
    auto ok = GetDlgItem(dialog,IDOK);
    auto cancel = GetDlgItem(dialog,IDCANCEL);
    auto &text = testing->text;
    if (!same(dialog,text.title) || !same(GetDlgItem(dialog,11),text.hint) ||
        !same(ok,text.select) || !same(cancel,text.cancel) ||
        GetNextDlgTabItem(dialog,list,FALSE) != ok || GetNextDlgTabItem(dialog,ok,FALSE) != cancel ||
        GetNextDlgTabItem(dialog,cancel,FALSE) != list ||
        SendMessageW(dialog,DM_GETDEFID,0,0) != MAKELONG(IDOK,DC_HASDEFID)) {
        EndDialog(dialog,Failed);
        return;
    }
    SendMessageW(dialog,WM_COMMAND,IDOK,0);
}
using Handle = std::unique_ptr<void, decltype(&hhh_media_stop)>;
Handle start(HWND h, DWORD pid, Stats &s, bool imagesOnly = false) {
    Picker picker{{L"합성 창", L"Déplacez la fenêtre", L"選択(&S)", L"Annulla"}};
    picker.add(h);
    if (picker.choices.size() != 1 || picker.choices.front().second->pid != pid) {
        printf("choice failed %d\n",s.id);
        return {nullptr, hhh_media_stop};
    }
    if (!seconds) {
        testing = &picker;
        auto timer = SetTimer(nullptr, 0, 100, selectSynthetic);
        if (!timer) return {nullptr, hhh_media_stop};
        int result = picker.select();
        KillTimer(nullptr,timer);
        testing = nullptr;
        if (result != Ok || picker.chosen != picker.choices[0].second) return {nullptr, hhh_media_stop};
    }
    if (seconds) s.locate(h);
    picker.choices[0].second->pending = std::make_unique<PendingSession>();
    auto token = remember(picker.choices[0].second);
    Config config = stills ? Config{1,250000,500000,0,0,250000} : Config{0,33333,66666,seconds?250000:0,0,33333};
    if (imagesOnly) config = Config{1,250000,500000,0,1,0};
    auto callbacks = s.callbacks();
    int status = 0;
    int64_t code = 0;
    auto result = hhh_media_start(token, &config,&callbacks,&status,&code);
    printf("start %d status=%d code=%lld\n",s.id,status,code);
    s.startStatus = status;
    s.startCode = code;
    if (result) {
        auto reused = hhh_media_start(token,&config,&callbacks,&status,&code);
        if (reused || status != Expired) ++s.bad;
        if (reused) hhh_media_stop(reused);
    }
    return {result, hhh_media_stop};
}
// Only manipulate this test's own synthetic child. Keep the other track
// recording while the first leaves the desktop and returns without consent.
int coverageChecks(Child &child, HWND first, HWND second) {
    DWORD pid = child.info.dwProcessId;
    int bottom = GetSystemMetrics(SM_YVIRTUALSCREEN) + GetSystemMetrics(SM_CYVIRTUALSCREEN);
    auto position = [&](int top, int w, int h) {
        if (child.find(L"One") != first ||
            !SetWindowPos(first, nullptr, 0, top, w, h, SWP_NOZORDER|SWP_NOACTIVATE)) return false;
        return SUCCEEDED(DwmFlush());
    };
    if (!position(bottom-180, 3840, 2160) || fullyDisplayed(first)) return 26;
    Stats denied(1);
    if (start(first, pid, denied) || denied.startStatus != Refused || denied.startCode != TargetGone ||
        denied.thumbs || denied.samples || denied.bytes) return 27;
    if (!position(0, 1920, 1080) || !fullyDisplayed(first)) return 28;
    Stats red(1), green(2);
    auto a = start(first, pid, red), b = start(second, pid, green);
    if (!a || !b) return 29;
    Sleep(2000);
    if (!position(bottom-180, 1920, 1080)) return 30;
    for (int i=0; i<40 && !red.releases; ++i) Sleep(50);
    if (red.releases != 1 || red.stops != 1 || red.stopCode != TargetGone) return 31;
    auto stopped = red.samples.load(), live = green.samples.load();
    if (!position(0, 1920, 1080)) return 32;
    Sleep(1000);
    a.reset();
    b.reset();
    if (red.samples != stopped || green.samples <= live || green.stops || green.gaps ||
        !red.ok() || !green.ok()) return 33;
    printf("Off-screen UHD refused before any pixels, moved track stopped without automatic restart, peer continued\n");
    return 0;
}
uint64_t cpu() {
    FILETIME created{}, exited{}, kernel{}, user{};
    GetProcessTimes(GetCurrentProcess(),&created,&exited,&kernel,&user);
    auto ticks = [](FILETIME f){return (uint64_t(f.dwHighDateTime)<<32) | f.dwLowDateTime;};
    return (ticks(kernel) + ticks(user)) / 10;
}
// Reproduce a slow setup that returns after the first-frame deadline but
// before the outer worker limit. This is a failed start, not a held worker.
int slowStartChecks(Child &child, HWND first) {
    static Stats red{1};
    beforeSession = [] { Sleep(5100); };
    auto a = start(first, child.info.dwProcessId, red);
    printf("late setup status=%d code=%lld sessions=%d samples=%d\n",
           red.startStatus, red.startCode, capturesStarted.load(), red.samples.load());
    if (a || red.startStatus != Failed || red.startCode != HRESULT_FROM_WIN32(ERROR_TIMEOUT))
        return 39;
    if (capturesStarted || red.samples || red.thumbs || red.bytes || red.releases) return 40;
    return 0;
}

// Windows never answers the first window. The caller must get its thread back,
// a second window must be refused at once, and nothing may be released while
// the held worker can still use it.
int blockedChecks(Child &child, HWND first, HWND second) {
    static winrt::handle entered{CreateEventW(nullptr, TRUE, FALSE, nullptr)};
    static winrt::handle resume{CreateEventW(nullptr, TRUE, FALSE, nullptr)};
    static std::atomic_bool returned{false};
    beforeSession = [] { SetEvent(entered.get()); WaitForSingleObject(resume.get(), INFINITE); };
    std::thread([] {
        Sleep(20000);
        if (!returned) { printf("start never returned\n"); TerminateProcess(GetCurrentProcess(), 30); }
    }).detach();
    seconds = 1; // no picker dialog or decoder
    static Stats red{1}, green{2}, again{1};
    auto began = hhh_media_tick();
    auto a = start(first, child.info.dwProcessId, red);
    auto took = hhh_media_tick() - began;
    returned = true;
    printf("first refused after %lld ms\n", took / 1000);
    if (WaitForSingleObject(entered.get(), 0) != WAIT_OBJECT_0) return 31;
    if (a || red.startStatus != Blocked || !red.startCode || took > 12000000) return 32;
    began = hhh_media_tick();
    auto b = start(second, child.info.dwProcessId, green);
    took = hhh_media_tick() - began;
    if (b || green.startStatus != Blocked || green.startCode || took > 1000000) return 33;
    if (red.releases || green.releases) return 34;
    beforeSession = nullptr;
    SetEvent(resume.get());
    // On a computer whose own capture is stuck the worker stays held here.
    for (int i = 0; i < 100 && !red.releases; ++i) Sleep(100);
    if (red.releases != 1) {
        printf("Windows capture itself does not answer: recovery not checked\n");
        return 35;
    }
    // The person was told this window is not recorded: a late answer must
    // not make Windows capture it, however briefly.
    if (capturesStarted) return 38;
    Sleep(200);
    auto c = start(first, child.info.dwProcessId, again);
    if (!c) return 36;
    c.reset();
    if (red.releases != 1 || again.releases != 1) return 37;
    printf("Blocked start, immediate refusal, single release and recovery OK\n");
    return 0;
}
void report(const Stats &a, const Stats &b, int64_t start, int64_t finish) {
    std::vector<int64_t> skew;
    for (auto *s : {&a,&b}) {
        auto &other = s==&a ? b.times : a.times;
        int n=0;
        for (auto t:s->times) {
            if (t < start || t >= finish) continue;
            ++n;
            auto j=std::lower_bound(other.begin(),other.end(),t);
            int64_t distance = j==other.end() ? INT64_MAX : *j-t;
            if (j!=other.begin()) distance=std::min(distance,t-j[-1]);
            skew.push_back(distance);
        }
        double fps = 1000000.0*n / (finish-start);
        printf("id=%d interval_samples=%d fps=%.3f target_shortfall_pct=%.3f\n",s->id,n,fps,
               std::max(0.,100.-100.*fps/(stills?4:30)));
    }
    std::sort(skew.begin(),skew.end());
    if (!skew.empty()) printf("nearest_qpc_us_p95=%lld max=%lld\n",
                              skew[(skew.size()-1)*95/100],skew.back());
}
}
int wmain(int argc, wchar_t **argv) try {
    setvbuf(stdout,nullptr,_IONBF,0);
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    if (argc==2 && !wcscmp(argv[1], L"guard")) {
        int result = samplerChecks();
        return result ? result : guardChecks();
    }
    bool slowStart = false;
    bool childMode = argc==4 && !wcscmp(argv[3], L"child");
    const wchar_t *mode = argc==1 ? L"normal" : argv[1];
    if (argc==3 || childMode) {
        seconds = _wtoi(argv[2]);
        if (seconds < (childMode ? 0 : 2) || seconds > 32400) return 9;
        stills = !wcscmp(mode, L"stills");
        four = !wcscmp(mode, L"four");
        layered = !wcscmp(mode, L"4k-layered");
        uhd = layered || !wcscmp(mode, L"4k");
        coverage = !wcscmp(mode, L"coverage");
        blocked = !wcscmp(mode, L"blocked");
        slowStart = !wcscmp(mode, L"slow-start");
        if (!stills && !four && !uhd && !coverage && !blocked && !slowStart &&
            wcscmp(mode, L"normal")) return 9;
        if (childMode) return windows();
    } else if (argc != 1) return 9;
    printf("support %d unlocked %d\n",hhh_media_supported(),unlocked());
    Apartment apartment;
    {
        NormalSlot first, second;
        first.acquire(true);
        try { second.acquire(false); return 10; } catch (StopCode e) { if (e != CodecError) return 11; }
        first.release();
        second.acquire(false);
        try { first.acquire(true); return 12; } catch (StopCode e) { if (e != CodecError) return 13; }
    }
    Child child;
    STARTUPINFOW si{};
    si.cb=sizeof si;
    std::wstring cmd = std::wstring(L"\"")+argv[0]+L"\" "+mode+L" "+std::to_wstring(seconds)+L" child";
    if (!CreateProcessW(nullptr, cmd.data(),nullptr,nullptr,FALSE,0,nullptr,nullptr,&si,&child.info)) return 3;
    WaitForInputIdle(child.info.hProcess,3000);
    for (int i=0; i<40 && !child.find(L"Cover"); ++i) Sleep(50);
    auto first=child.find(L"One"), second=child.find(L"Two"), cover=child.find(L"Cover");
    if (!first || !second || !cover) return 4;
    if (coverage) return coverageChecks(child, first, second);
    if (blocked) return blockedChecks(child, first, second);
    if (slowStart) return slowStartChecks(child, first);
    if (!seconds) {
        Stats picture{1};
        auto image = start(first, child.info.dwProcessId, picture, true);
        if (!image) return 41;
        image.reset();
        if (!picture.thumbs || !picture.images || picture.bad || picture.releases != 1 ||
            picture.samples || picture.bytes || encoderStarts || capturesStarted != 1) return 42;
    }
    Stats red{1}, green{2};
    auto a = start(first,child.info.dwProcessId,red);
    if (!a) return 5;
    auto b = start(second,child.info.dwProcessId,green);
    if (!b) return 6;
    if (seconds) {
        Stats red2{1}, green2{2};
        Handle c{nullptr, hhh_media_stop}, d{nullptr, hhh_media_stop};
        if (four) {
            auto third = child.find(L"Four"), fourth = child.find(L"Five");
            if (!third || !fourth) return 4;
            c = start(third, child.info.dwProcessId, red2);
            d = start(fourth, child.info.dwProcessId, green2);
            if (!c || !d) return 6;
        }
        Sleep(1000);
        auto zero = hhh_media_tick();
        auto base = cpu();
        for (int i=0; i<seconds && !red.stops && !green.stops; ++i) {
            Sleep(1000);
            if (i % 10 == 0 || i+1==seconds) {
                DWORD handles{};
                GetProcessHandleCount(GetCurrentProcess(),&handles);
                auto elapsed=hhh_media_tick()-zero;
                printf("elapsed_us=%lld cpu_cores=%.3f working_bytes=%llu handles=%lu red=%d green=%d\n",
                       elapsed,double(cpu()-base)/elapsed,hhh_media_footprint(),handles,
                       red.samples.load(),green.samples.load());
            }
        }
        auto finish = hhh_media_tick();
        a.reset();
        b.reset();
        report(red,green,zero,finish);
        bool ok = red.ok();
        if (four) {
            c.reset();
            d.reset();
            report(red2, green2, zero, finish);
            bool ok3 = red2.ok(), ok4 = green2.ok();
            ok = ok && ok3 && ok4 && !red2.stops && !green2.stops && !red2.gaps && !green2.gaps;
        }
        return green.ok() && ok && !red.stops && !green.stops && !red.gaps && !green.gaps &&
               finish-zero>=seconds*1000000LL ? 0 : 10;
    }
    Sleep(1100);
    SetWindowPos(first,nullptr,40,70,480,320,SWP_NOZORDER|SWP_NOACTIVATE);
    Sleep(950);
    ShowWindow(first,SW_SHOWMINNOACTIVE);
    Sleep(550);
    ShowWindow(first,SW_SHOWNOACTIVATE);
    Sleep(950);
    a.reset();
    auto count = green.samples.load();
    Sleep(1000);
    PostMessageW(second,WM_CLOSE,0,0);
    for (int i=0; i<20 && green.stops == 0; ++i) Sleep(100);
    b.reset();
    bool ok = red.ok();
    return green.ok() && ok && green.samples > count && red.stops==0 && green.stops==1 &&
           red.resizes>0 && red.gaps>0 ? 0 : 7;
} catch (winrt::hresult_error &error) {
    printf("native failure %08x\n",unsigned(error.code()));
    return 8;
} catch (StopCode code) {
    printf("guard failed %d\n", int(code));
    return 17;
}
