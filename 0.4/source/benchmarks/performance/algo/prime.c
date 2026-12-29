#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <windows.h>

/* int64 to match the Mynux i64 integer path; Python uses bigints. */
static int64_t is_prime(int64_t n) {
    if (n < 2) return 0;
    if (n % 2 == 0) return n == 2 ? 1 : 0;
    int64_t i = 3;
    while (i * i <= n) {
        if (n % i == 0) return 0;
        i += 2;
    }
    return 1;
}

static int64_t count_primes(int64_t n) {
    int64_t c = 0;
    int64_t x = 2;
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
    /* args: warmup samples limit batch */
    int warmup = argc > 1 ? atoi(argv[1]) : 5;
    int samples = argc > 2 ? atoi(argv[2]) : 30;
    int64_t limit = argc > 3 ? (int64_t)atoll(argv[3]) : 10000;
    int batch = argc > 4 ? atoi(argv[4]) : 1;

    /* The limit is re-read through a volatile slot each call and a compiler
       memory barrier is emitted between calls, so the optimizer cannot hoist
       the pure count_primes result out of the batch loop or strength-reduce
       the repeated work away (that would DCE the timed benchmark). */
    volatile int64_t vlimit = limit;
    int64_t expected = count_primes((int64_t)vlimit);
    /* Checksum accumulator lives across warmup and every timed iteration,
       so each count_primes result is consumed and cannot be eliminated. */
    int64_t total = 0;

    for (int w = 0; w < warmup; w++) {
        int64_t L = vlimit;
        total += count_primes(L);
        __asm__ volatile("" ::: "memory");
    }

    double per[300];
    for (int s = 0; s < samples; s++) {
        double t0 = now_ms();
        int64_t acc = 0;
        for (int b = 0; b < batch; b++) {
            int64_t L = vlimit;
            acc += count_primes(L);
            __asm__ volatile("" ::: "memory");
        }
        double t1 = now_ms();
        total += acc;
        per[s] = (t1 - t0) / batch;
    }

    int64_t expected_total = expected * (warmup + (int64_t)samples * batch);
    int ok = total == expected_total;

    printf("{\"backend\":\"c\",\"result\":%lld,\"batch\":%d,\"warmup\":%d,\"samples\":%d,",
           (long long)expected, batch, warmup, samples);
    printf("\"checksum\":%lld,\"expected_total\":%lld,\"ok\":%d,\"per_run_ms\":[",
           (long long)total, (long long)expected_total, ok);
    for (int s = 0; s < samples; s++) {
        if (s > 0) printf(",");
        printf("%.6f", per[s]);
    }
    printf("]}\n");
    return 0;
}
