package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.util.Random;
import org.junit.Test;

public class PushBackoffTest {

    private static final class FixedRandom extends Random {
        private final int value;

        FixedRandom(int value) {
            this.value = value;
        }

        @Override
        public int nextInt(int bound) {
            return Math.min(value, bound - 1);
        }
    }

    @Test
    public void delayDoublesWithJitterAndCapsAtMaximum() {
        PushBackoff backoff = new PushBackoff(1000L, 8000L, new FixedRandom(0));
        assertEquals(500L, backoff.nextDelayMs());
        assertEquals(1000L, backoff.nextDelayMs());
        assertEquals(2000L, backoff.nextDelayMs());
        assertEquals(4000L, backoff.nextDelayMs());
        assertEquals(4000L, backoff.nextDelayMs());
        assertEquals(4000L, backoff.nextDelayMs());
    }

    @Test
    public void jitterStaysWithinTheUpperHalfOfTheCeiling() {
        PushBackoff high = new PushBackoff(1000L, 60000L, new FixedRandom(100000));
        long first = high.nextDelayMs();
        assertTrue(first >= 500L && first <= 1000L);
        PushBackoff low = new PushBackoff(1000L, 60000L, new FixedRandom(0));
        assertEquals(500L, low.nextDelayMs());
        PushBackoff reset = new PushBackoff(1000L, 60000L, new FixedRandom(100000));
        reset.nextDelayMs();
        reset.nextDelayMs();
        reset.reset();
        long afterReset = reset.nextDelayMs();
        assertTrue(afterReset >= 500L && afterReset <= 1000L);
    }

    @Test
    public void rejectsInvalidBounds() {
        assertThrows(
            IllegalArgumentException.class,
            () -> new PushBackoff(0L, 1000L, new Random())
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> new PushBackoff(2000L, 1000L, new Random())
        );
        assertThrows(IllegalArgumentException.class, () -> new PushBackoff(1000L, 1000L, null));
    }
}
