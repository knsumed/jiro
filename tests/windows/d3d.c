/* A Direct3D 11 program for jiro's Wine test: it opens a window, makes a
 * device and a swap chain (DXVK turns them into Vulkan, lavapipe draws),
 * names the adapter, clears the window in turn to a few colours and
 * presents them, then closes after a few seconds. Build with mingw:
 *   x86_64-w64-mingw32-gcc -O2 -o d3d.exe d3d.c -ld3d11 -ldxgi -luuid */
#define COBJMACROS
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>
#include <d3d11.h>
#include <dxgi.h>

static LRESULT CALLBACK proc(HWND w, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == WM_DESTROY) {
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(w, msg, wp, lp);
}

/* Reads back the pixel in the middle of what was just cleared, so the
 * test can tell drawing from presenting. */
static void look(ID3D11Device *dev, ID3D11DeviceContext *ctx, ID3D11RenderTargetView *rtv, int quiet)
{
    ID3D11Resource *res = NULL;
    ID3D11RenderTargetView_GetResource(rtv, &res);
    D3D11_TEXTURE2D_DESC d;
    ID3D11Texture2D_GetDesc((ID3D11Texture2D *)res, &d);
    d.Usage = D3D11_USAGE_STAGING;
    d.BindFlags = 0;
    d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    d.MiscFlags = 0;
    ID3D11Texture2D *st = NULL;
    D3D11_MAPPED_SUBRESOURCE m;
    if (FAILED(ID3D11Device_CreateTexture2D(dev, &d, NULL, &st))) { printf("win: d3d11 no staging\n"); return; }
    static const float rose[4] = {0.816f, 0.467f, 0.541f, 1};
    if (!quiet) ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, rose);
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)st, res);
    if (SUCCEEDED(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)st, 0, D3D11_MAP_READ, 0, &m))) {
        unsigned px = *(unsigned *)((char *)m.pData + d.Height / 2 * m.RowPitch + d.Width / 2 * 4);
        if (!quiet) printf("win: d3d11 drew %08x\n", px);
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)st, 0);
    }
    fflush(stdout);
    ID3D11Texture2D_Release(st);
    ID3D11Resource_Release(res);
}

int main(int argc, char **argv)
{
    int secs = argc > 1 ? atoi(argv[1]) : 10;
    const char *mode = argc > 2 ? argv[2] : "";
    WNDCLASSA c = {0};
    c.lpfnWndProc = proc;
    c.hInstance = GetModuleHandleA(NULL);
    c.hCursor = LoadCursorA(NULL, (LPCSTR)IDC_ARROW);
    c.lpszClassName = "jiro-d3d";
    RegisterClassA(&c);
    HWND w = CreateWindowExA(0, "jiro-d3d", "Direct3D 11 on jiro", WS_OVERLAPPEDWINDOW,
                             CW_USEDEFAULT, CW_USEDEFAULT, 400, 300, NULL, NULL, c.hInstance, NULL);
    if (!w) { printf("win: d3d window failed %lu\n", GetLastError()); return 1; }
    ShowWindow(w, SW_SHOW);

    DXGI_SWAP_CHAIN_DESC sd = {0};
    sd.BufferCount = 2;
    sd.BufferDesc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    sd.OutputWindow = w;
    sd.SampleDesc.Count = 1;
    sd.Windowed = TRUE;
    sd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    ID3D11Device *dev = NULL;
    ID3D11DeviceContext *ctx = NULL;
    IDXGISwapChain *sc = NULL;
    D3D_FEATURE_LEVEL got = 0;
    HRESULT hr = D3D11CreateDeviceAndSwapChain(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION,
                                               &sd, &sc, &dev, &got, &ctx);
    if (FAILED(hr)) { printf("win: d3d11 device failed 0x%08lx\n", (unsigned long)hr); return 1; }

    IDXGIDevice *xd = NULL;
    IDXGIAdapter *ad = NULL;
    DXGI_ADAPTER_DESC desc = {0};
    if (SUCCEEDED(ID3D11Device_QueryInterface(dev, &IID_IDXGIDevice, (void **)&xd)) &&
        SUCCEEDED(IDXGIDevice_GetAdapter(xd, &ad)))
        IDXGIAdapter_GetDesc(ad, &desc);
    printf("win: d3d11 on %ls, feature level %x\n", desc.Description, (unsigned)got);
    fflush(stdout);

    ID3D11Texture2D *back = NULL;
    ID3D11RenderTargetView *rtv = NULL;
    IDXGISwapChain_GetBuffer(sc, 0, &IID_ID3D11Texture2D, (void **)&back);
    ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)back, NULL, &rtv);
    /* jiro's rose, then the red of window.c, then beige. */
    static const float colours[3][4] = {{0.816f, 0.467f, 0.541f, 1}, {0.784f, 0.227f, 0.227f, 1}, {0.788f, 0.725f, 0.561f, 1}};
    DWORD end = GetTickCount() + secs * 1000;
    int frames = 0;
    MSG m;
    while (GetTickCount() < end) {
        while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE)) {
            if (m.message == WM_QUIT) end = 0;
            DispatchMessageA(&m);
        }
        ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, NULL);
        ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, colours[frames / 30 % 3]);
        if (!strcmp(mode, "flush")) ID3D11DeviceContext_Flush(ctx);
        if (!strcmp(mode, "sync")) look(dev, ctx, rtv, 1);
        if (FAILED(IDXGISwapChain_Present(sc, 1, 0))) { printf("win: d3d11 present failed\n"); return 1; }
        if (++frames == 30) { printf("win: d3d11 presented 30 frames\n"); fflush(stdout); }
        if (frames == 31) look(dev, ctx, rtv, 0);
    }
    printf("win: d3d11 done after %d frames\n", frames);
    return 0;
}
