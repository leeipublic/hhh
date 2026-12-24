// Windows 10+ x64. A new AppContainer with no capabilities per request.
// No network, child processes, extra shared handles or changes to installed ACLs.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <sddl.h>
#include <userenv.h>
#include <memory>
#include <string>

namespace {
struct Handle {
    HANDLE value = nullptr;
    ~Handle() { if (value && value != INVALID_HANDLE_VALUE) CloseHandle(value); }
    Handle() = default;
    Handle(const Handle&) = delete;
    Handle& operator=(const Handle&) = delete;
};

struct Sid {
    PSID value = nullptr;
    ~Sid() { if (value) FreeSid(value); }
};

bool restricted(HANDLE process) {
    Handle token;
    if (!OpenProcessToken(process, TOKEN_QUERY, &token.value)) return false;
    DWORD bytes, container = 0;
    TOKEN_GROUPS caps{};
    PROCESS_MITIGATION_CHILD_PROCESS_POLICY policy{};
    return GetTokenInformation(token.value, TokenIsAppContainer, &container, sizeof(container), &bytes)
        && container && GetTokenInformation(token.value, TokenCapabilities, &caps, sizeof(caps), &bytes)
        && !caps.GroupCount && GetProcessMitigationPolicy(process, ProcessChildProcessPolicy,
                                                          &policy, sizeof(policy))
        && policy.NoChildProcessCreation;
}

struct Attributes {
    LPPROC_THREAD_ATTRIBUTE_LIST list = nullptr;
    ~Attributes() { if (list) DeleteProcThreadAttributeList(list); }
    template<class T> bool set(DWORD_PTR name, T& value) {
        return UpdateProcThreadAttribute(list, 0, name, &value, sizeof(value), nullptr, nullptr);
    }
};

DWORD launch(PSID id, LPCWSTR directory, HANDLE input, char* output, DWORD capacity) {
    Handle job, reader, writer, source, errors;
    job.value = CreateJobObjectW(nullptr, nullptr);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    limits.ProcessMemoryLimit = 2ull * 1024 * 1024 * 1024;
    if (!job.value || !SetInformationJobObject(job.value, JobObjectExtendedLimitInformation,
                                                &limits, sizeof(limits))) return 1;
    SECURITY_ATTRIBUTES inherit{sizeof(inherit), nullptr, TRUE};
    errors.value = CreateFileW(L"NUL", GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                               &inherit, OPEN_EXISTING, 0, nullptr);
    if (errors.value == INVALID_HANDLE_VALUE ||
        !DuplicateHandle(GetCurrentProcess(), input, GetCurrentProcess(), &source.value,
                         0, TRUE, DUPLICATE_SAME_ACCESS) ||
        !CreatePipe(&reader.value, &writer.value, nullptr, 4096) ||
        !SetHandleInformation(writer.value, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)) return 2;
    SIZE_T size = 0;
    InitializeProcThreadAttributeList(nullptr, 4, 0, &size);
    auto storage = std::make_unique<BYTE[]>(size);
    Attributes attr;
    auto list = reinterpret_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(storage.get());
    if (!InitializeProcThreadAttributeList(list, 4, 0, &size)) return 3;
    attr.list = list;
    SECURITY_CAPABILITIES capabilities{id, nullptr, 0, 0};
    HANDLE allowed[]{source.value, writer.value, errors.value};
    DWORD children = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    if (!attr.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, allowed) ||
        !attr.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, job.value) ||
        !attr.set(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, children) ||
        !attr.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, capabilities)) return 4;
    STARTUPINFOEXW start{};
    start.StartupInfo.cb = sizeof(start);
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    start.StartupInfo.hStdInput = source.value;
    start.StartupInfo.hStdOutput = writer.value;
    start.StartupInfo.hStdError = errors.value;
    start.lpAttributeList = list;
    const auto exe = std::wstring(directory) + L"\\hhh-report.exe";
    auto args = L"\"" + exe + L"\" receive";
    wchar_t root[MAX_PATH];
    DWORD count = GetSystemWindowsDirectoryW(root, MAX_PATH);
    if (!count || count >= MAX_PATH) return 5;
    std::wstring env = std::wstring(L"LOCALAPPDATA=") + directory;
    env.push_back(0);
    env += L"PYINSTALLER_RESET_ENVIRONMENT=1";
    env.push_back(0);
    env += L"SystemRoot=";
    env += root;
    env.push_back(0);
    PROCESS_INFORMATION info{};
    // A hidden console would still require a console host. Use only the
    // explicitly inherited streams and never attach to a console.
    if (!CreateProcessW(exe.c_str(), args.data(), nullptr, nullptr, TRUE,
                        EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT |
                        DETACHED_PROCESS | CREATE_SUSPENDED,
                        env.data(), directory, &start.StartupInfo, &info)) return 6;
    Handle process, thread;
    process.value = info.hProcess;
    thread.value = info.hThread;
    auto stop = [&]() {
        TerminateJobObject(job.value, 1);
        WaitForSingleObject(process.value, 5000);
    };
    if (!restricted(process.value) || ResumeThread(thread.value) == DWORD(-1)) {
        stop();
        return 7;
    }
    // Only a short JSON verdict is expected. A stalled or flooding verifier
    // dies with the job even if the outer application cancels this request.
    DWORD code, bytes;
    if (WaitForSingleObject(process.value, 120000) != WAIT_OBJECT_0 ||
        !GetExitCodeProcess(process.value, &code) || code != 0) {
        stop();
        return 8;
    }
    if (!PeekNamedPipe(reader.value, nullptr, 0, nullptr, &bytes, nullptr)
        || !bytes || bytes >= capacity) return 9;
    DWORD read;
    if (!ReadFile(reader.value, output, bytes, &read, nullptr) || read != bytes) return 10;
    output[bytes] = 0;
    return 0;
}
}

extern "C" __declspec(dllexport) BOOL restricted_receiver() {
    return restricted(GetCurrentProcess());
}

// Create a fresh private directory before copying the engine. Its inheritable
// DACL grants the owner full control and only this one-use SID read/execute.
extern "C" __declspec(dllexport) BOOL prepare_receiver(LPCWSTR name, LPCWSTR directory) try {
    Sid sid;
    LPWSTR raw = nullptr;
    if (FAILED(DeriveAppContainerSidFromAppContainerName(name, &sid.value)) ||
        !ConvertSidToStringSidW(sid.value, &raw)) return FALSE;
    std::unique_ptr<wchar_t, decltype(&LocalFree)> text(raw, LocalFree);
    auto acl = std::wstring(L"D:P(A;OICI;FA;;;OW)(A;OICI;GRGX;;;") + raw + L")";
    SECURITY_ATTRIBUTES security{sizeof(security), nullptr, FALSE};
    if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.c_str(), SDDL_REVISION_1, &security.lpSecurityDescriptor, nullptr)) return FALSE;
    BOOL created = CreateDirectoryW(directory, &security);
    LocalFree(security.lpSecurityDescriptor);
    return created;
} catch (...) { return FALSE; }

extern "C" __declspec(dllexport) DWORD run_receiver(LPCWSTR name, LPCWSTR directory,
                                                   HANDLE input, char* reply, DWORD size) try {
    Sid sid;
    // Never reuse a registered identity, even if the name happened to collide.
    if (FAILED(CreateAppContainerProfile(name, name, name, nullptr, 0, &sid.value))) return 11;
    DWORD result = 12;
    try {
        result = launch(sid.value, directory, input, reply, size);
    } catch (...) {}
    if (FAILED(DeleteAppContainerProfile(name))) return 13;
    return result;
} catch (...) { return 12; }
