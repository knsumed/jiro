/* mv FROM TO: rename(2) alone, without what mv(1) checks before. MIT. */
#include <stdio.h>

int main(int argc, char **argv) {
    if (argc != 3 || rename(argv[1], argv[2]) != 0) {
        perror("mv");
        return 1;
    }
    printf("mv: ok\n");
    return 0;
}
