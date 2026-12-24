// QA only. No network address other than the test's own IPv4 loopback.
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <windows.h>
#include <cstdio>

int main() {
    unsigned short port = 0;
    if (fread(&port, sizeof(port), 1, stdin) != 1 || port < 1024) return 1;
    HANDLE outside = CreateFileW(L"..\\unshared", GENERIC_READ, FILE_SHARE_READ,
                                 nullptr, OPEN_EXISTING, 0, nullptr);
    DWORD read = outside == INVALID_HANDLE_VALUE ? GetLastError() : 0;
    HANDLE write = CreateFileW(L"blocked", GENERIC_WRITE, 0, nullptr, CREATE_NEW, 0, nullptr);
    DWORD create = write == INVALID_HANDLE_VALUE ? GetLastError() : 0;
    WSADATA init;
    if (WSAStartup(MAKEWORD(2, 2), &init) != 0) return 2;
    SOCKET sock = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    sockaddr_in addr{};
    addr.sin_family = AF_INET;
    addr.sin_port = htons(port);
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    int result = (sock == INVALID_SOCKET ||
                  connect(sock, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)))
                     ? WSAGetLastError() : 0;
    if (sock != INVALID_SOCKET) closesocket(sock);
    WSACleanup();
    printf("%lu %lu %d", read, create, result);
    return 0;
}
