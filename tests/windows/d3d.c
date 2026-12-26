/* A Direct3D 11 program for arcane's Wine test. It opens a window, makes a
 * device and a swap chain (DXVK turns them into Vulkan, lavapipe draws),
 * compiles two HLSL shaders with Wine's d3dcompiler, and draws a turning
 * triangle in arcane's colours on a dark background for a few seconds.
 * Build with mingw:
 *   x86_64-w64-mingw32-gcc -O2 -o d3d.exe d3d.c -ld3d11 -ldxgi -ld3dcompiler_47 -luuid
 *
 * The frames always draw: DXVK 3.1 on lavapipe does not show a frame that
 * is only cleared (the clear waits for a draw that never comes). */
#define COBJMACROS
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>
#include <d3d11.h>
#include <d3dcompiler.h>
#include <dxgi.h>

static LRESULT CALLBACK proc(HWND w, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == WM_DESTROY) {
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcA(w, msg, wp, lp);
}

/* Three corners from the vertex number, turned by `angle`; each corner
 * has one of arcane's colours (rose, red, beige). */
static const char hlsl[] =
    "cbuffer turn : register(b0) { float angle; float aspect; float2 pad; };\n"
    "struct v2p { float4 pos : SV_Position; float4 colour : COLOR; };\n"
    "v2p vs(uint id : SV_VertexID) {\n"
    "    static const float3 colours[3] = { float3(0.816, 0.467, 0.541), float3(0.784, 0.227, 0.227), float3(0.788, 0.725, 0.561) };\n"
    "    float a = angle + id * 2.0943951;\n"
    "    v2p o;\n"
    "    o.pos = float4(0.8 * sin(a) / aspect, 0.8 * cos(a), 0.5, 1);\n"
    "    o.colour = float4(colours[id], 1);\n"
    "    return o;\n"
    "}\n"
    "float4 ps(v2p i) : SV_Target { return i.colour; }\n";

static ID3DBlob *compile(const char *entry, const char *target)
{
    ID3DBlob *code = NULL, *errors = NULL;
    if (FAILED(D3DCompile(hlsl, sizeof hlsl - 1, "arcane.hlsl", NULL, NULL, entry, target, 0, 0, &code, &errors))) {
        printf("win: d3d11 %s did not compile: %s\n", entry, errors ? (const char *)ID3D10Blob_GetBufferPointer(errors) : "?");
        return NULL;
    }
    return code;
}

int main(int argc, char **argv)
{
    // Else each letter is a write, and others' come between them.
    setvbuf(stdout, NULL, _IOFBF, 4096);
    int secs = argc > 1 ? atoi(argv[1]) : 10;
    WNDCLASSA c = {0};
    c.lpfnWndProc = proc;
    c.hInstance = GetModuleHandleA(NULL);
    c.hCursor = LoadCursorA(NULL, (LPCSTR)IDC_ARROW);
    c.lpszClassName = "arcane-d3d";
    RegisterClassA(&c);
    HWND w = CreateWindowExA(0, "arcane-d3d", "Direct3D 11 on arcane", WS_OVERLAPPEDWINDOW,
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

    ID3DBlob *vsc = compile("vs", "vs_4_0"), *psc = compile("ps", "ps_4_0");
    if (!vsc || !psc) return 1;
    ID3D11VertexShader *vs = NULL;
    ID3D11PixelShader *ps = NULL;
    if (FAILED(ID3D11Device_CreateVertexShader(dev, ID3D10Blob_GetBufferPointer(vsc), ID3D10Blob_GetBufferSize(vsc), NULL, &vs)) ||
        FAILED(ID3D11Device_CreatePixelShader(dev, ID3D10Blob_GetBufferPointer(psc), ID3D10Blob_GetBufferSize(psc), NULL, &ps))) {
        printf("win: d3d11 shaders refused\n");
        return 1;
    }
    float turn[4] = {0, 1, 0, 0};
    D3D11_BUFFER_DESC bd = {sizeof turn, D3D11_USAGE_DEFAULT, D3D11_BIND_CONSTANT_BUFFER, 0, 0, 0};
    ID3D11Buffer *cb = NULL;
    ID3D11Device_CreateBuffer(dev, &bd, NULL, &cb);
    printf("win: d3d11 shaders compiled\n");
    fflush(stdout);

    ID3D11Texture2D *back = NULL;
    ID3D11RenderTargetView *rtv = NULL;
    IDXGISwapChain_GetBuffer(sc, 0, &IID_ID3D11Texture2D, (void **)&back);
    ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)back, NULL, &rtv);
    D3D11_TEXTURE2D_DESC td;
    ID3D11Texture2D_GetDesc(back, &td);
    D3D11_VIEWPORT vp = {0, 0, (float)td.Width, (float)td.Height, 0, 1};
    turn[1] = (float)td.Width / td.Height;
    static const float dark[4] = {0.11f, 0.10f, 0.11f, 1};
    DWORD start = GetTickCount(), end = start + secs * 1000;
    int frames = 0;
    MSG m;
    while (GetTickCount() < end) {
        while (PeekMessageA(&m, NULL, 0, 0, PM_REMOVE)) {
            if (m.message == WM_QUIT) end = 0;
            DispatchMessageA(&m);
        }
        turn[0] = (GetTickCount() - start) / 1000.0f;
        ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)cb, 0, NULL, turn, 0, 0);
        ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, NULL);
        ID3D11DeviceContext_RSSetViewports(ctx, 1, &vp);
        ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, dark);
        ID3D11DeviceContext_IASetPrimitiveTopology(ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ID3D11DeviceContext_VSSetShader(ctx, vs, NULL, 0);
        ID3D11DeviceContext_VSSetConstantBuffers(ctx, 0, 1, &cb);
        ID3D11DeviceContext_PSSetShader(ctx, ps, NULL, 0);
        ID3D11DeviceContext_Draw(ctx, 3, 0);
        if (FAILED(IDXGISwapChain_Present(sc, 1, 0))) { printf("win: d3d11 present failed\n"); return 1; }
        if (++frames == 30) { printf("win: d3d11 presented 30 frames\n"); fflush(stdout); }
    }
    printf("win: d3d11 done after %d frames\n", frames);
    return 0;
}
