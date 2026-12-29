#include <stdio.h>
#include <stdlib.h>
#include <windows.h>

static int is_prime(int n) {
    if (n < 2) return 0;
    if (n % 2 == 0) return n == 2 ? 1 : 0;
    int i = 3;
    while (i * i <= n) {
        if (n % i == 0) return 0;
        i += 2;
    }
    return 1;
}

static int count_primes(int n) {
    int c = 0;
    int x = 2;
    while (x <= n) {
        if (is_prime(x) == 1) c++;
        x++;
    }
    return c;
}

static double now_ms(void) {
    LARGE_INTEGER freq, ctr;
    QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&ctr);
    return (double)ctr.QuadPart / (double)freq.QuadPart * 1000.0;
}

int main(int argc, char **argv) {
    int warmup = argc > 1 ? atoi(argv[1]) : 3;
    int samples = argc > 2 ? atoi(argv[2]) : 15;
    int limit = 2000;

    int result = count_primes(limit);
    for (int w = 0; w < warmup; w++) count_primes(limit);

    printf("{\"backend\":\"c\",\"result\":%d,\"per_run_ms\":[", result);
    for (int s = 0; s < samples; s++) {
        double t0 = now_ms();
        count_primes(limit);
        double t1 = now_ms();
        if (s > 0) printf(",");
        printf("%.6f", t1 - t0);
    }
    printf("]}\n");
    return 0;
}
