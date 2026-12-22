/* tone [HZ] [MS] [RATE] - play a sine wave through the sound card from a user program */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <myos.h>

int main(int argc, char **argv) {
    int hz = argc > 1 ? atoi(argv[1]) : 440;
    int ms = argc > 2 ? atoi(argv[2]) : 1000;
    int rate = argc > 3 ? atoi(argv[3]) : 44100;
    if (hz < 20 || hz > 20000 || ms < 1 || ms > 60000) {
        printf("usage: tone [HZ 20-20000] [MS] [RATE]\n");
        return 1;
    }
    int stream = myos_audio_open(rate, 2);
    if (stream < 0) {
        printf("tone: no sound card (error %d)\n", -stream);
        return 1;
    }
    short block[2 * 512];
    long total = (long)rate * ms / 1000;
    for (long at = 0; at < total;) {
        int n = 0;
        for (; n < 512 && at < total; n++, at++) {
            short v = (short)(12000 * sin(2 * 3.14159265358979 * hz * at / rate));
            block[2 * n] = block[2 * n + 1] = v;
        }
        if (myos_audio_write(stream, block, n * 4) < 0) return 1;
    }
    myos_audio_drain(stream);
    printf("played %d Hz for %d ms at %d Hz\n", hz, ms, rate);
    return 0;
}
