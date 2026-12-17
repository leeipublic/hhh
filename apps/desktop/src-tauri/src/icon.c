#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objbase.h>
#include <shellapi.h>
#include <shlobj.h>

static int render_icon(HICON icon, unsigned char *out) {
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
        ok = DrawIconEx(dc, 0, 0, icon, 64, 64, 0, NULL, DI_NORMAL);
        GdiFlush();
        if (ok) memcpy(out, bits, 64*64*4);
        SelectObject(dc, prev);
    }
    if (bmp) DeleteObject(bmp);
    if (dc) DeleteDC(dc);
    DestroyIcon(icon);
    return ok;
}

// Only executable paths collected by the native process enumerator reach here.
int hhh_pixels(const wchar_t *path, unsigned char *out) {
    wchar_t root[] = L"C:\\";
    root[0] = path[0];
    if (GetDriveTypeW(root) != DRIVE_FIXED) return 0;

    // Tokio workers do not inherit COM initialization from the UI thread.
    HRESULT hr = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
    SHFILEINFOW file = {0};
    int ok = 0;
    if (SUCCEEDED(hr) || hr == RPC_E_CHANGED_MODE) {
        if (SHGetFileInfoW(path, 0, &file, sizeof(file), SHGFI_ICON | SHGFI_LARGEICON) && file.hIcon)
            ok = render_icon(file.hIcon, out);
    }
    if (SUCCEEDED(hr)) CoUninitialize();
    if (!ok) {
        HICON embedded = NULL;
        if (ExtractIconExW(path, 0, &embedded, NULL, 1) == 1 && embedded)
            ok = render_icon(embedded, out);
    }
    return ok;
}
