/* A Windows program with a window, for arcane's Wine test: it paints a
 * coloured band and a line of text, says so, and closes itself after a
 * few seconds (or when a key is pressed in it). "window.exe keep N" only
 * starts Wine's desktop (explorer) and keeps it N seconds: Wine waits 10
 * seconds for it, too little on a slow machine (QEMU without KVM), so the
 * test starts it first. Build with mingw:
 *   x86_64-w64-mingw32-gcc -O2 -mwindows -o window.exe window.c -lgdi32 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

static int painted;

static LRESULT CALLBACK proc(HWND w, UINT msg, WPARAM wp, LPARAM lp)
{
    switch (msg) {
    case WM_PAINT: {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(w, &ps);
        RECT r;
        GetClientRect(w, &r);
        HBRUSH bg = CreateSolidBrush(RGB(0xf4, 0xee, 0xe4));
        FillRect(dc, &r, bg);
        DeleteObject(bg);
        RECT band = {0, 0, r.right, 48};
        HBRUSH red = CreateSolidBrush(RGB(0xc8, 0x3a, 0x3a));
        FillRect(dc, &band, red);
        DeleteObject(red);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, RGB(0x20, 0x20, 0x20));
        const char *t = "Hello from Windows, on arcane";
        TextOutA(dc, 24, 72, t, lstrlenA(t));
        EndPaint(w, &ps);
        if (!painted++) {
            printf("win: window painted %ldx%ld\n", r.right, r.bottom);
            fflush(stdout);
        }
        return 0;
    }
    case WM_KEYDOWN:
        printf("win: key %u\n", (unsigned)wp);
        fflush(stdout);
        /* fall through */
    case WM_TIMER:
        DestroyWindow(w);
        return 0;
    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(w, msg, wp, lp);
}

int main(int argc, char **argv)
{
    // Else each letter is a write, and others' come between them.
    setvbuf(stdout, NULL, _IOFBF, 4096);
    if (argc > 2 && !strcmp(argv[1], "keep")) {
        GetDesktopWindow();
        printf("win: desktop kept\n");
        fflush(stdout);
        Sleep(atoi(argv[2]) * 1000);
        return 0;
    }
    int secs = argc > 1 ? atoi(argv[1]) : 10;
    WNDCLASSA c = {0};
    c.lpfnWndProc = proc;
    c.hInstance = GetModuleHandleA(NULL);
    c.hCursor = LoadCursorA(NULL, (LPCSTR)IDC_ARROW);
    c.lpszClassName = "arcane-test";
    if (!RegisterClassA(&c)) { printf("win: class failed %lu\n", GetLastError()); return 1; }
    HWND w = CreateWindowExA(0, "arcane-test", "Windows on arcane", WS_OVERLAPPEDWINDOW,
                             CW_USEDEFAULT, CW_USEDEFAULT, 420, 200, NULL, NULL, c.hInstance, NULL);
    if (!w) { printf("win: window failed %lu\n", GetLastError()); return 1; }
    ShowWindow(w, SW_SHOW);
    UpdateWindow(w);
    SetTimer(w, 1, secs * 1000, NULL);
    MSG m;
    while (GetMessageA(&m, NULL, 0, 0) > 0) {
        TranslateMessage(&m);
        DispatchMessageA(&m);
    }
    printf("win: window closed\n");
    return painted ? 0 : 1;
}
