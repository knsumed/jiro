/* The language arcane gives a Linux program. MIT. */
#include <stdio.h>
#include <stdlib.h>

int main(void) {
    const char *lang = getenv("LANG"), *language = getenv("LANGUAGE");
    printf("LANG=%s LANGUAGE=%s\n", lang ? lang : "-", language ? language : "-");
    return 0;
}
