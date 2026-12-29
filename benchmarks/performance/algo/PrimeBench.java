import java.util.Locale;

public class PrimeBench {

    static int isPrime(int n) {
        if (n < 2) return 0;
        if (n % 2 == 0) return n == 2 ? 1 : 0;
        int i = 3;
        while (i * i <= n) {
            if (n % i == 0) return 0;
            i += 2;
        }
        return 1;
    }

    static int countPrimes(int n) {
        int c = 0;
        int x = 2;
        while (x <= n) {
            if (isPrime(x) == 1) c++;
            x++;
        }
        return c;
    }

    public static void main(String[] args) {
        int warmup = args.length > 0 ? Integer.parseInt(args[0]) : 3;
        int samples = args.length > 1 ? Integer.parseInt(args[1]) : 15;
        int limit = 2000;

        int result = countPrimes(limit);
        for (int w = 0; w < warmup; w++) countPrimes(limit);

        double[] per = new double[samples];
        for (int s = 0; s < samples; s++) {
            long t0 = System.nanoTime();
            countPrimes(limit);
            per[s] = (System.nanoTime() - t0) / 1e6;
        }

        StringBuilder sb = new StringBuilder();
        sb.append("{\"backend\":\"java\",\"result\":").append(result).append(",\"per_run_ms\":[");
        for (int s = 0; s < samples; s++) {
            if (s > 0) sb.append(",");
            sb.append(String.format(Locale.ROOT, "%.6f", per[s]));
        }
        sb.append("]}");
        System.out.println(sb.toString());
    }
}
