/* hello.c - the first C program for My Rust OS: tests our C library (printf, malloc, files, input) */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <time.h>

int main(int argc, char **argv) {
    printf("Hello from C on My Rust OS!\n");
    printf("argc = %d:", argc);
    for (int i = 0; i < argc; i++) printf(" [%s]", argv[i]);
    printf("\n");
    printf("numbers: %d %5d|%-5d| %x %08.3f %.14g %g %e\n", -42, 7, 7, 255, 3.14159, 0.1 + 0.2, 1e20, 12345.678);
    volatile double two = 2, one = 1, half = 0.5; /* volatile: really compute at run time */
    printf("math: sqrt(2)=%.15g\n", sqrt(two));
    printf("  pi=%.15g\n", atan(one) * 4);
    printf("  exp(1)=%.15g\n", exp(one));
    printf("  pow(2,0.5)=%.15g\n", pow(two, half));
    printf("  sin(1)=%.15g floor(-2.5)=%g fmod(7,3)=%g\n", sin(one), floor(-2.5 * one), fmod(7 * one, 3));

    /* malloc: a million bytes in small pieces, then free them */
    char **blocks = malloc(10000 * sizeof(char *));
    for (int i = 0; i < 10000; i++) { blocks[i] = malloc(100); memset(blocks[i], i, 100); }
    for (int i = 0; i < 10000; i++) free(blocks[i]);
    free(blocks);
    printf("malloc: 10000 blocks ok\n");

    FILE *f = fopen("c_test.txt", "w");
    if (!f) { perror("fopen"); return 1; }
    fprintf(f, "written by C at %ld\n", (long)time(0));
    fclose(f);
    char line[100];
    f = fopen("c_test.txt", "r");
    if (f && fgets(line, sizeof line, f)) printf("file: %s", line);
    if (f) fclose(f);

    time_t now = time(0);
    char date[64];
    strftime(date, sizeof date, "%A %d %B %Y %H:%M:%S", localtime(&now));
    printf("date: %s\n", date);

    printf("What is your name? ");
    if (fgets(line, sizeof line, stdin)) {
        line[strcspn(line, "\n")] = 0;
        printf("Hi %s!\n", line);
    }
    return 7;
}
