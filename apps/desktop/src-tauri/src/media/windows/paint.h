#pragma once

// Shared by the native player and standalone still viewer.
static inline void paintPicture(HWND window, const uint8_t *pixels, uint32_t sw, uint32_t sh) {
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
