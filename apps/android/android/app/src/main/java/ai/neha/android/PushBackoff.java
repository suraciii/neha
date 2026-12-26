package ai.neha.android;

import java.util.Random;

/**
 * Exponential reconnect backoff with equal jitter for the built-in Push Relay
 * stream.
 *
 * <p>Pure Java 8 so the delay schedule is unit-tested without a device. Each
 * call doubles the ceiling up to {@code maxMs}; the returned delay is half the
 * ceiling plus a random slice of the other half, so a deployment restarting
 * never receives a synchronized reconnect storm.
 */
final class PushBackoff {

    static final long DEFAULT_INITIAL_MS = 1000L;
    static final long DEFAULT_MAX_MS = 60_000L;

    private final long initialMs;
    private final long maxMs;
    private final Random random;
    private long ceilingMs;

    PushBackoff() {
        this(DEFAULT_INITIAL_MS, DEFAULT_MAX_MS, new Random());
    }

    PushBackoff(long initialMs, long maxMs, Random random) {
        if (initialMs <= 0 || maxMs < initialMs || random == null) {
            throw new IllegalArgumentException("invalid backoff bounds");
        }
        this.initialMs = initialMs;
        this.maxMs = maxMs;
        this.random = random;
        this.ceilingMs = initialMs;
    }

    /** Returns the next delay in milliseconds and advances the exponential ceiling. */
    long nextDelayMs() {
        long ceiling = ceilingMs;
        long half = ceiling / 2;
        int jitter = half > 0 ? random.nextInt((int) Math.min(half + 1, Integer.MAX_VALUE)) : 0;
        long delay = half + jitter;
        long next = ceiling > maxMs / 2 ? maxMs : ceiling * 2;
        ceilingMs = Math.min(maxMs, next);
        return delay;
    }

    void reset() {
        ceilingMs = initialMs;
    }
}
