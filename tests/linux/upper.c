/* Reads lines typed in jyu and writes them back in capitals. MIT. */
#include <ctype.h>
#include <stdio.h>

int main(void) {
    char line[256];
    while (fgets(line, sizeof line, stdin)) {
        for (char *c = line; *c; c++) *c = (char)toupper((unsigned char)*c);
        fputs(line, stdout);
        fflush(stdout);
    }
    printf("upper: end\n");
    return 0;
}
