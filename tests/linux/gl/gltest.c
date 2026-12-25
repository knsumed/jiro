/* OpenGL ES through EGL without a window: says who draws, draws a triangle
 * in a texture with a shader and reads it back; then, killed in the middle
 * of drawing ("gltest forever" does that until it ends), nothing stays. MIT. */
#include <stdio.h>
#include <string.h>
#include <unistd.h>

/* EGL's and OpenGL's own names (Khronos headers), those used here. */
typedef void *P;
P eglGetPlatformDisplay(unsigned platform, P native, const long *attribs);
unsigned eglInitialize(P d, int *major, int *minor), eglBindAPI(unsigned api);
unsigned eglMakeCurrent(P d, P draw, P read, P ctx), eglTerminate(P d);
P eglCreateContext(P d, P config, P share, const int *attribs);
int eglGetError(void);
const char *glGetString(unsigned name);
unsigned glCreateShader(unsigned type), glCreateProgram(void), glGetError(void), glCheckFramebufferStatus(unsigned t);
void glShaderSource(unsigned s, int n, const char *const *text, const int *len), glCompileShader(unsigned s);
void glAttachShader(unsigned p, unsigned s), glLinkProgram(unsigned p), glUseProgram(unsigned p);
void glGetProgramiv(unsigned p, unsigned name, int *v), glBindAttribLocation(unsigned p, unsigned i, const char *name);
void glGenTextures(int n, unsigned *t), glBindTexture(unsigned target, unsigned t);
void glTexImage2D(unsigned target, int level, int inside, int w, int h, int border, unsigned format, unsigned type, const void *px);
void glGenFramebuffers(int n, unsigned *f), glBindFramebuffer(unsigned target, unsigned f);
void glFramebufferTexture2D(unsigned target, unsigned at, unsigned kind, unsigned t, int level);
void glViewport(int x, int y, int w, int h), glClearColor(float r, float g, float b, float a), glClear(unsigned what);
void glVertexAttribPointer(unsigned i, int n, unsigned type, unsigned char norm, int stride, const void *at);
void glEnableVertexAttribArray(unsigned i), glDrawArrays(unsigned mode, int first, int n), glFlush(void);
void glReadPixels(int x, int y, int w, int h, unsigned format, unsigned type, void *px);

#define CHECK(c, what) do { if (!(c)) { printf("gl: failed: %s (egl %#x, gl %#x)\n", what, eglGetError(), glGetError()); return 1; } } while (0)

static unsigned shader(unsigned type, const char *text) {
    unsigned s = glCreateShader(type);
    glShaderSource(s, 1, &text, 0);
    glCompileShader(s);
    return s;
}

int main(int argc, char **argv) {
    enum { SURFACELESS = 0x31DD, ES = 0x30A0, RGBA = 0x1908, BYTES = 0x1401, TEX2D = 0x0DE1, FB = 0x8D40 };
    int major, minor;
    P d = eglGetPlatformDisplay(SURFACELESS, 0, 0);
    CHECK(d && eglInitialize(d, &major, &minor) && eglBindAPI(ES), "display");
    P ctx = eglCreateContext(d, 0, 0, (int[]){ 0x3098, 2, 0x3038 });
    CHECK(ctx && eglMakeCurrent(d, 0, 0, ctx), "context");
    printf("gl: %s, %s\n", glGetString(0x1F01), glGetString(0x1F02));
    unsigned p = glCreateProgram(), tex, fb;
    glAttachShader(p, shader(0x8B31, "attribute vec2 at; varying vec2 c; void main() { c = at * .5 + .5; gl_Position = vec4(at, 0, 1); }"));
    glAttachShader(p, shader(0x8B30, "precision mediump float; varying vec2 c; void main() { gl_FragColor = vec4(c.x, c.y, 1, 1); }"));
    glBindAttribLocation(p, 0, "at");
    glLinkProgram(p);
    int linked = 0;
    glGetProgramiv(p, 0x8B82, &linked);
    CHECK(linked, "shaders");
    glUseProgram(p);
    glGenTextures(1, &tex);
    glBindTexture(TEX2D, tex);
    glTexImage2D(TEX2D, 0, RGBA, 256, 256, 0, RGBA, BYTES, 0);
    glGenFramebuffers(1, &fb);
    glBindFramebuffer(FB, fb);
    glFramebufferTexture2D(FB, 0x8CE0, TEX2D, tex, 0);
    CHECK(glCheckFramebufferStatus(FB) == 0x8CD5, "framebuffer");
    glViewport(0, 0, 256, 256);
    glVertexAttribPointer(0, 2, 0x1406, 0, 0, (float[]){ -1, -1, 1, -1, -1, 1 });
    glEnableVertexAttribArray(0);
    do {
        glClearColor(1, 0, 0, 1);
        glClear(0x4000);
        glDrawArrays(4, 0, 3);
        glFlush();
    } while (argc > 1);
    static unsigned char px[256][256][4];
    glReadPixels(0, 0, 256, 256, RGBA, BYTES, px);
    /* Inside the triangle its place is its colour; outside it is red. */
    unsigned char *in = px[40][100], *out = px[200][200];
    CHECK(in[0] >= 99 && in[0] <= 102 && in[1] >= 39 && in[1] <= 42 && in[2] == 255, "inside");
    CHECK(out[0] == 255 && !out[1] && !out[2] && glGetError() == 0, "outside");
    eglMakeCurrent(d, 0, 0, 0);
    eglTerminate(d);
    printf("gl: triangle ok\n");
    return 0;
}
