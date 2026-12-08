package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import org.junit.Test;

public class InstallSessionRecordTest {

    @Test
    public void aConditionalClearReadsOnceAndLeavesADifferentSession() {
        MemoryStore store = new MemoryStore();
        store.record = new InstallSessionRecord.Record(7, "2026.12.1");

        assertEquals("2026.12.1", InstallSessionRecord.clearIfMatches(store, 7));
        assertNull(store.record);
        assertEquals(1, store.reads.get());

        store.record = new InstallSessionRecord.Record(8, "2026.12.2");
        assertNull(InstallSessionRecord.clearIfMatches(store, 7));
        assertEquals(8, store.record.sessionId);
        assertEquals("2026.12.2", store.record.version);
    }

    @Test
    public void aNewRecordWaitsForTheOldConditionalClearToFinish() throws Exception {
        LatchedStore store = new LatchedStore();
        store.record = new InstallSessionRecord.Record(7, "2026.12.1");
        AtomicReference<String> cleared = new AtomicReference<>();

        Thread oldReceipt = new Thread(() -> cleared.set(InstallSessionRecord.clearIfMatches(store, 7)));
        oldReceipt.start();
        assertTrue(store.readStarted.await(1, TimeUnit.SECONDS));

        Thread freshInstall = new Thread(() -> InstallSessionRecord.persist(store, 8, "2026.12.2"));
        freshInstall.start();
        assertFalse(
            "a new write must wait for the conditional clear to finish",
            store.writeEntered.await(200, TimeUnit.MILLISECONDS)
        );

        store.releaseRead.countDown();
        oldReceipt.join(2000);
        freshInstall.join(2000);

        assertEquals("2026.12.1", cleared.get());
        assertEquals("the clear must not read the record twice", 1, store.reads.get());
        assertEquals(8, store.record.sessionId);
        assertEquals("2026.12.2", store.record.version);
    }

    @Test
    public void persistRetriesOnceAndReportsAFailedRecord() {
        MemoryStore retried = new MemoryStore();
        retried.failedWrites = 1;
        assertTrue(InstallSessionRecord.persist(retried, 7, "2026.12.1"));
        assertEquals(2, retried.writes.get());
        assertEquals(7, retried.record.sessionId);

        MemoryStore refused = new MemoryStore();
        refused.failedWrites = 2;
        assertFalse(InstallSessionRecord.persist(refused, 8, "2026.12.2"));
        assertNull(refused.record);
    }

    private static class MemoryStore implements InstallSessionRecord.Store {
        volatile InstallSessionRecord.Record record;
        final AtomicInteger reads = new AtomicInteger();
        final AtomicInteger writes = new AtomicInteger();
        int failedWrites;

        @Override
        public InstallSessionRecord.Record read() {
            reads.incrementAndGet();
            return record;
        }

        @Override
        public boolean write(InstallSessionRecord.Record next) {
            writes.incrementAndGet();
            if (writes.get() <= failedWrites) return false;
            record = next;
            return true;
        }

        @Override
        public void clear() {
            record = null;
        }
    }

    private static final class LatchedStore implements InstallSessionRecord.Store {
        volatile InstallSessionRecord.Record record;
        final AtomicInteger reads = new AtomicInteger();
        final CountDownLatch readStarted = new CountDownLatch(1);
        final CountDownLatch releaseRead = new CountDownLatch(1);
        final CountDownLatch writeEntered = new CountDownLatch(1);

        @Override
        public InstallSessionRecord.Record read() {
            reads.incrementAndGet();
            readStarted.countDown();
            try {
                releaseRead.await();
            } catch (InterruptedException interrupted) {
                Thread.currentThread().interrupt();
            }
            return record;
        }

        @Override
        public boolean write(InstallSessionRecord.Record next) {
            writeEntered.countDown();
            record = next;
            return true;
        }

        @Override
        public void clear() {
            record = null;
        }
    }
}
