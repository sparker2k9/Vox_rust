import java.math.BigDecimal;
import java.util.Random;

/**
 * Differential fixture generator for the JavaRandom reimplementation.
 *
 * This harness only uses the JDK (java.util.Random is a JDK class, not
 * Mojang code). When javac/java are available on the test machine, the
 * Rust test `random_differential.rs` compiles and runs this file and
 * compares its output against mc-core's JavaRandom on the fly.
 *
 * The draw order matches tests/tools/gen_random_fixtures.ps1 exactly so
 * both generators produce interchangeable files. Doubles/floats are
 * emitted as exact integer numerators (value = num / 2^53, num / 2^24;
 * the products are integers below 2^53 / 2^24, so the rounding is exact);
 * Gaussians are emitted as exact decimal strings via BigDecimal.
 *
 * Usage: java GenRandomFixtures
 */
public class GenRandomFixtures {

    /** Exposes the protected next(bits) primitive for fixture capture. */
    static final class ExposedRandom extends Random {
        ExposedRandom(long seed) {
            super(seed);
        }

        int nextBits(int bits) {
            return next(bits);
        }
    }

    private static final long[] SEEDS = {
        0L, 1L, -1L, 123456789L,
        Long.MIN_VALUE, Long.MAX_VALUE,
        4811293544703139325L, 999999999999999999L
    };

    private interface LongDrawer {
        long draw();
    }

    private interface DoubleDrawer {
        double draw();
    }

    public static void main(String[] args) {
        StringBuilder sb = new StringBuilder();
        sb.append("{\n");
        sb.append("  \"generator\": \"GenRandomFixtures.java (real JDK java.util.Random)\",\n");
        sb.append("  \"has_gaussian\": true,\n");
        sb.append("  \"cases\": [\n");
        for (int i = 0; i < SEEDS.length; i++) {
            ExposedRandom r = new ExposedRandom(SEEDS[i]);
            sb.append("  {\n");
            sb.append("    \"seed\": ").append(SEEDS[i]).append(",\n");
            sb.append("    \"next_bits31\": ").append(json(() -> r.nextBits(31), 6)).append(",\n");
            sb.append("    \"next_bits16\": ").append(json(() -> r.nextBits(16), 4)).append(",\n");
            sb.append("    \"next_int\": ").append(json(() -> (long) r.nextInt(), 8)).append(",\n");
            sb.append("    \"next_int_bound_10\": ").append(json(() -> (long) r.nextInt(10), 8)).append(",\n");
            sb.append("    \"next_int_bound_97\": ").append(json(() -> (long) r.nextInt(97), 4)).append(",\n");
            sb.append("    \"next_long\": ").append(json(r::nextLong, 4)).append(",\n");
            sb.append("    \"next_double_num\": ")
              .append(json(() -> (long) (r.nextDouble() * (double) (1L << 53)), 4)).append(",\n");
            sb.append("    \"next_float_num\": ")
              .append(json(() -> (long) (r.nextFloat() * (float) (1 << 24)), 3)).append(",\n");
            sb.append("    \"next_gaussian\": ").append(decimalsJson(() -> r.nextGaussian(), 4)).append("\n");
            sb.append("  }");
            if (i + 1 < SEEDS.length) {
                sb.append(",");
            }
            sb.append("\n");
        }
        sb.append("  ]\n");
        sb.append("}\n");
        System.out.print(sb);
    }

    private static String json(LongDrawer drawer, int count) {
        StringBuilder sb = new StringBuilder("[");
        for (int i = 0; i < count; i++) {
            if (i > 0) {
                sb.append(",");
            }
            sb.append(drawer.draw());
        }
        return sb.append("]").toString();
    }

    private static String decimalsJson(DoubleDrawer drawer, int count) {
        StringBuilder sb = new StringBuilder("[");
        for (int i = 0; i < count; i++) {
            if (i > 0) {
                sb.append(",");
            }
            sb.append('"').append(new BigDecimal(drawer.draw())).append('"');
        }
        return sb.append("]").toString();
    }
}
