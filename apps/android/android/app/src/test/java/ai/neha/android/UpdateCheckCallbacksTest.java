package ai.neha.android;

import static org.junit.Assert.assertEquals;

import java.util.concurrent.atomic.AtomicInteger;
import org.junit.Test;

public class UpdateCheckCallbacksTest {

    @Test
    public void theFirstCallerIsRetainedAndConcurrentCallersFinishOnce() {
        UpdateCheckCallbacks callbacks = new UpdateCheckCallbacks();
        AtomicInteger first = new AtomicInteger();
        AtomicInteger second = new AtomicInteger();
        AtomicInteger third = new AtomicInteger();

        callbacks.add(first::incrementAndGet);
        callbacks.finishAll();
        callbacks.finishAll();
        assertEquals(1, first.get());

        callbacks.add(second::incrementAndGet);
        callbacks.add(third::incrementAndGet);
        callbacks.finishAll();
        callbacks.finishAll();
        assertEquals(1, second.get());
        assertEquals(1, third.get());
    }

    @Test
    public void oneFailedCallerDoesNotStrandAnother() {
        UpdateCheckCallbacks callbacks = new UpdateCheckCallbacks();
        AtomicInteger completed = new AtomicInteger();
        callbacks.add(
            () -> {
                throw new IllegalStateException("closed call");
            }
        );
        callbacks.add(completed::incrementAndGet);
        callbacks.finishAll();
        assertEquals(1, completed.get());
    }
}
