/* A Windows console program for arcane's Wine test: it prints, reads a
 * file it wrote, and reports its Windows version. Build with mingw:
 *   x86_64-w64-mingw32-gcc -O2 -o hello.exe hello.c */
#include <stdio.h>
#include <string.h>
#include <windows.h>

int main(int argc, char **argv)
{
    // Else each letter is a write, and others' come between them.
    setvbuf(stdout, NULL, _IOFBF, 4096);
    char buf[64] = {0};
    DWORD n = 0;
    HANDLE f = CreateFileA("C:\\arcane-test.txt", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    if (f == INVALID_HANDLE_VALUE) { printf("win: create failed %lu\n", GetLastError()); return 1; }
    WriteFile(f, "jinxed", 6, &n, NULL);
    CloseHandle(f);
    f = CreateFileA("C:\\arcane-test.txt", GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    ReadFile(f, buf, sizeof buf - 1, &n, NULL);
    CloseHandle(f);
    DeleteFileA("C:\\arcane-test.txt");
    SYSTEM_INFO si;
    GetNativeSystemInfo(&si);
    printf("win: hello from Windows, argc=%d, file '%s', %lu cpu\n", argc, buf, si.dwNumberOfProcessors);
    printf("win: ok\n");
    return 0;
}
