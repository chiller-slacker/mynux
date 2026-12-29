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
    # argv: warmup samples limit batch
    warmup = int(sys.argv[1]) if len(sys.argv) > 1 else 5
    samples = int(sys.argv[2]) if len(sys.argv) > 2 else 30
    limit = int(sys.argv[3]) if len(sys.argv) > 3 else 10000
    batch = int(sys.argv[4]) if len(sys.argv) > 4 else 1

    # Reference result, consumed by the running checksum below (not discarded).
    expected = count_primes(limit)
    total = 0

    # Warmup: results are still accumulated so they are not dead code.
    for _ in range(warmup):
        total += count_primes(limit)

    per_call_ms = []
    for _ in range(samples):
        t0 = time.perf_counter_ns()
        acc = 0
        for _ in range(batch):
            acc += count_primes(limit)
        t1 = time.perf_counter_ns()
        total += acc
        per_call_ms.append((t1 - t0) / 1e6 / batch)

    expected_total = expected * (warmup + samples * batch)
    ok = total == expected_total
    print(json.dumps({
        "backend": "python",
        "result": expected,
        "batch": batch,
        "warmup": warmup,
        "samples": samples,
        "checksum": total,
        "expected_total": expected_total,
        "ok": ok,
        "per_run_ms": per_call_ms,
    }))


if __name__ == "__main__":
    main()
