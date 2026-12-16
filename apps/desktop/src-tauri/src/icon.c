#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shellapi.h>
#include <shlobj.h>

// Only executable paths collected by the native process enumerator reach here.
int hhh_pixels(const wchar_t *path, unsigned char *out) {
    wchar_t root[] = L"C:\\";
    root[0] = path[0];
    if (GetDriveTypeW(root) != DRIVE_FIXED) return 0;
    SHFILEINFOW file = {0};
    if (!SHGetFileInfoW(path, 0, &file, sizeof(file), SHGFI_ICON | SHGFI_LARGEICON) || !file.hIcon) return 0;
    BITMAPINFO bi = {0};
    bi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bi.bmiHeader.biWidth = 64;
    bi.bmiHeader.biHeight = -64;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    HDC dc = CreateCompatibleDC(NULL);
    void *bits = NULL;
    HBITMAP bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &bits, NULL, 0);
    int ok = 0;
    if (dc && bmp && bits) {
        HGDIOBJ prev = SelectObject(dc, bmp);
        memset(bits, 0, 64*64*4);
        ok = DrawIconEx(dc, 0, 0, file.hIcon, 64, 64, 0, NULL, DI_NORMAL);
        GdiFlush();
        if (ok) memcpy(out, bits, 64*64*4);
        SelectObject(dc, prev);
    }
    if (bmp) DeleteObject(bmp);
    if (dc) DeleteDC(dc);
    DestroyIcon(file.hIcon);
    return ok;
}
