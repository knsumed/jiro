// jxrun: runs an arcane .jx program on a Linux x86-64 host, for the build and
// the tests. It is a host tool, not part of arcane. The program runs natively;
// its `int 0x4A` traps as SIGSEGV and is served here like jinxed does.
//   jxrun <program.jx> [args...]   (exit code = the program's)
#define _GNU_SOURCE
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <ucontext.h>
#include <unistd.h>

#define BASE 0x40000000UL
#define STACK_TOP 0x41000000UL
#define HEAP 0x42000000UL
#define HEAP_MAX (64UL << 20)
#define MAX_IMAGE (8UL << 20)

static uint64_t heap_next = HEAP;
static uint64_t args_text;
static int64_t start_ms = -1;

static uint64_t alloc(uint64_t n) {
  uint64_t size = (8 + n + 7) & ~7UL;
  if (n > HEAP_MAX || heap_next + size > HEAP + HEAP_MAX) {
    fprintf(stderr, "run: not enough memory\n");
    _exit(102);
  }
  uint64_t at = heap_next;
  heap_next += size;
  *(uint64_t *)at = n;
  return at;
}

// An arcane text (address of [len][bytes]) as a C string, or NULL.
static char *path_of(uint64_t text, char *buf, size_t cap) {
  if (!text) return NULL;
  uint64_t len = *(uint64_t *)text;
  if (len == 0 || len >= cap) return NULL;
  memcpy(buf, (char *)text + 8, len);
  buf[len] = 0;
  return buf;
}

static void crash(const char *what) {
  fflush(stdout);
  fprintf(stderr, "program crashed: %s\n", what);
  _exit(99);
}

static void on_segv(int sig, siginfo_t *si, void *ctx) {
  ucontext_t *uc = ctx;
  greg_t *r = uc->uc_mcontext.gregs;
  unsigned char *ip = (unsigned char *)r[REG_RIP];
  if (ip[0] != 0xCD || ip[1] != 0x4A) crash("page fault");
  uint64_t n = r[REG_RAX], a = r[REG_RDI], b = r[REG_RSI], c = r[REG_RDX];
  char p[512];
  int64_t ret = 0;
  switch (n) {
  case 1: fwrite((void *)a, 1, b, stdout); break;
  case 2: fflush(stdout); _exit((int)(int64_t)a);
  case 3: printf("%lld", (long long)(int64_t)a); break;
  case 4: ret = alloc(a); memset((char *)ret + 8, 0, a); break;
  case 5: {
    struct stat st;
    char *s = path_of(a, p, sizeof p);
    ret = (s && stat(s, &st) == 0 && S_ISREG(st.st_mode)) ? st.st_size : -1;
    break;
  }
  case 6: {
    char *s = path_of(a, p, sizeof p);
    FILE *f = s ? fopen(s, "rb") : NULL;
    if (!f) { ret = -1; break; }
    ret = fread((char *)b + 8, 1, *(uint64_t *)b, f);
    fclose(f);
    break;
  }
  case 7: {
    char *s = path_of(a, p, sizeof p);
    if (!s || c > *(uint64_t *)b) { ret = -1; break; }
    FILE *f = fopen(s, "wb");
    if (!f) { ret = -1; break; }
    ret = fwrite((char *)b + 8, 1, c, f) == c ? 0 : -1;
    if (fclose(f) != 0) ret = -1;
    break;
  }
  case 8: ret = args_text; break;
  case 9: break; /* yield: one program, nothing to yield to */
  case 10: { /* sleep(ms) */
    int64_t ms = (int64_t)a;
    struct timespec ts = {0, 0};
    if (ms > 0) { ts.tv_sec = ms / 1000; ts.tv_nsec = (ms % 1000) * 1000000; }
    nanosleep(&ts, NULL);
    break;
  }
  case 11: { /* time(): ms since the program started */
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    int64_t now = (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
    ret = now - start_ms;
    break;
  }
  /* spawn, wait: jxrun runs one program only. */
  default: ret = -1;
  }
  r[REG_RAX] = ret;
  r[REG_RIP] += 2;
}

static void on_fpe(int s) { crash("divide error"); }
static void on_ill(int s) { crash("invalid opcode"); }

int main(int argc, char **argv) {
  if (argc < 2) { fprintf(stderr, "usage: jxrun <program.jx> [args...]\n"); return 2; }
  FILE *f = fopen(argv[1], "rb");
  if (!f) { perror(argv[1]); return 2; }
  static unsigned char file[MAX_IMAGE + 32];
  size_t n = fread(file, 1, sizeof file, f);
  fclose(f);
  if (n < 32 || memcmp(file, "JX\1\0", 4) != 0) { fprintf(stderr, "jxrun: not a program\n"); return 2; }
  uint32_t entry = *(uint32_t *)(file + 4), size = *(uint32_t *)(file + 8), zero = *(uint32_t *)(file + 12);
  if (size + (uint64_t)zero > MAX_IMAGE || 32 + (size_t)size > n) { fprintf(stderr, "jxrun: bad program\n"); return 2; }
  int prot = PROT_READ | PROT_WRITE | PROT_EXEC, flags = MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED;
  if (mmap((void *)BASE, MAX_IMAGE, prot, flags, -1, 0) == MAP_FAILED ||
      mmap((void *)(STACK_TOP - (1 << 20)), 1 << 20, PROT_READ | PROT_WRITE, flags, -1, 0) == MAP_FAILED ||
      mmap((void *)HEAP, HEAP_MAX, PROT_READ | PROT_WRITE, flags | MAP_NORESERVE, -1, 0) == MAP_FAILED) {
    perror("jxrun: mmap");
    return 2;
  }
  memcpy((void *)BASE, file + 32, size);

  size_t total = 0;
  for (int i = 2; i < argc; i++) total += strlen(argv[i]) + 1;
  {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    start_ms = (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
  }
  args_text = alloc(total ? total - 1 : 0);
  char *dst = (char *)args_text + 8;
  for (int i = 2; i < argc; i++) {
    size_t l = strlen(argv[i]);
    memcpy(dst, argv[i], l);
    dst += l;
    if (i + 1 < argc) *dst++ = ' ';
  }

  static char altstack[1 << 16];
  stack_t ss = {.ss_sp = altstack, .ss_size = sizeof altstack};
  sigaltstack(&ss, 0);
  struct sigaction sa = {0};
  sa.sa_sigaction = on_segv;
  sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
  sigaction(SIGSEGV, &sa, 0);
  signal(SIGFPE, on_fpe);
  signal(SIGILL, on_ill);
  setvbuf(stdout, NULL, _IOFBF, 1 << 16);
  __asm__ volatile("mov %0, %%rsp; jmp *%1" ::"r"(STACK_TOP), "r"(BASE + entry));
  return 0;
}
