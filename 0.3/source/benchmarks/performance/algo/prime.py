import sys
import time
import json


def is_prime(n):
    if n < 2:
        return 0
    if n % 2 == 0:
        return 1 if n == 2 else 0
    i = 3
    while i * i <= n:
        if n % i == 0:
            return 0
        i += 2
    return 1


def count_primes(n):
    c = 0
    x = 2
    while x <= n:
        if is_prime(x) == 1:
            c += 1
        x += 1
    return c


def main():
    warmup = int(sys.argv[1]) if len(sys.argv) > 1 else 3
    samples = int(sys.argv[2]) if len(sys.argv) > 2 else 15
    limit = 2000

    result = count_primes(limit)
    for _ in range(warmup):
        count_primes(limit)

    per = []
    for _ in range(samples):
        t0 = time.perf_counter_ns()
        count_primes(limit)
        per.append((time.perf_counter_ns() - t0) / 1e6)

    print(json.dumps({"backend": "python", "result": result, "per_run_ms": per}))


if __name__ == "__main__":
    main()
