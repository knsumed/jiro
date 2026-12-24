/* jifox: starts Firefox (from /usr/lib/firefox) the arcane way. MIT.
 *
 * The profile lives in /tmp/jifox: what you browse is forgotten when arcane
 * stops (arcane empties /tmp at start); downloads go to /arcane/home/downloads
 * (policies.json) and stay. Firefox's own sandbox needs Linux
 * namespaces and seccomp, which arcane has not: jinxed keeps programs apart. */
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static const char *const settings[][2] = {
    {"HOME", "/tmp/jifox"},
    {"TMPDIR", "/tmp"},
    {"GDK_BACKEND", "wayland"},
    {"MOZ_ENABLE_WAYLAND", "1"},
    {"MOZ_CRASHREPORTER_DISABLE", "1"},
    {"MOZ_DISABLE_CONTENT_SANDBOX", "1"},
    {"MOZ_DISABLE_GMP_SANDBOX", "1"},
    {"MOZ_DISABLE_RDD_SANDBOX", "1"},
    {"MOZ_DISABLE_SOCKET_PROCESS_SANDBOX", "1"},
    {"MOZ_DISABLE_UTILITY_SANDBOX", "1"},
    {"MOZ_DISABLE_GPU_SANDBOX", "1"},
    {"NO_AT_BRIDGE", "1"},
    {"GTK_A11Y", "none"},
    {"GSETTINGS_BACKEND", "memory"},
    // GTK's images (icons) are decoded by glycin's helper programs, which
    // it would put in a bubblewrap sandbox: jinxed has no namespaces for it.
    {"GLYCIN_DISABLE_SANDBOX", "i-know-the-risks"},
};

int main(int argc, char **argv) {
    for (size_t i = 0; i < sizeof settings / sizeof settings[0]; i++)
        setenv(settings[i][0], settings[i][1], 1);
    mkdir("/tmp/jifox", 0700);
    mkdir("/tmp/jifox/profile", 0700);
    char **args = calloc(argc + 4, sizeof *args);
    if (!args) return 1;
    int n = 0;
    args[n++] = "/usr/lib/firefox/firefox";
    args[n++] = "-profile";
    args[n++] = "/tmp/jifox/profile";
    args[n++] = "-no-remote";
    for (int i = 1; i < argc; i++) args[n++] = argv[i];
    args[n] = 0;
    execv(args[0], args);
    fprintf(stderr, "jifox: cannot start Firefox: %s\n", strerror(errno));
    return 1;
}
