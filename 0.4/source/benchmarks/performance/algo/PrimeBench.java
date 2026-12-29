import java.util.Locale;

public class PrimeBench {

    // i64 (long) to match the Mynux i64 integer path; Python uses bigints.
    static long isPrime(long n) {
        if (n < 2) return 0;
        if (n % 2 == 0) return n == 2 ? 1 : 0;
        long i = 3;
        while (i * i <= n) {
            if (n % i == 0) return 0;
            i += 2;
        }
        return 1;
    }

    static long countPrimes(long n) {
        long c = 0;
        long x = 2;
        while (x <= n) {
            if (isPrime(x) == 1) c++;
            x++;
        }
        return c;
    }

    public static void main(String[] args) {
        // args: warmup samples limit batch
        int warmup = args.length > 0 ? Integer.parseInt(args[0]) : 5;
        int samples = args.length > 1 ? Integer.parseInt(args[1]) : 30;
        long limit = args.length > 2 ? Long.parseLong(args[2]) : 10000L;
        int batch = args.length > 3 ? Integer.parseInt(args[3]) : 1;

        long expected = countPrimes(limit);
        // Checksum accumulator lives across warmup and every timed iteration,
        // so each countPrimes result is consumed and cannot be DCE'd away.
        long total = 0;

        for (int w = 0; w < warmup; w++) total += countPrimes(limit);

        double[] per = new double[samples];
        for (int s = 0; s < samples; s++) {
            long t0 = System.nanoTime();
            long acc = 0;
            for (int b = 0; b < batch; b++) acc += countPrimes(limit);
            long t1 = System.nanoTime();
            total += acc;
            per[s] = (t1 - t0) / 1e6 / batch;
        }

        long expectedTotal = expected * (warmup + (long) samples * batch);
        boolean ok = total == expectedTotal;

        StringBuilder sb = new StringBuilder();
        sb.append("{\"backend\":\"java\",\"result\":").append(expected);
        sb.append(",\"batch\":").append(batch);
        sb.append(",\"warmup\":").append(warmup);
        sb.append(",\"samples\":").append(samples);
        sb.append(",\"checksum\":").append(total);
        sb.append(",\"expected_total\":").append(expectedTotal);
        sb.append(",\"ok\":").append(ok);
        sb.append(",\"per_run_ms\":[");
        for (int s = 0; s < samples; s++) {
            if (s > 0) sb.append(",");
            sb.append(String.format(Locale.ROOT, "%.6f", per[s]));
        }
        sb.append("]}");
        System.out.println(sb.toString());
    }
}
