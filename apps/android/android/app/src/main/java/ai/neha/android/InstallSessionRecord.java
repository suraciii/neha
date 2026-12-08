package ai.neha.android;

import java.util.concurrent.atomic.AtomicInteger;

/**
 * The one persisted install-session record, with a process-wide lock around every
 * write and conditional clear so an old receipt cannot read, be overtaken by a new
 * install, and then delete that new record.
 *
 * <p>This class is plain Java: the Android-backed store lives in
 * {@link AppUpdater}, and the lock/compare/clear order is unit-tested with an
 * in-memory store.
 */
final class InstallSessionRecord {

    private static final Object LOCK = new Object();
    private static final int WRITE_ATTEMPTS = 2;

    static final class Record {
        final int sessionId;
        final String version;

        Record(int sessionId, String version) {
            this.sessionId = sessionId;
            this.version = version;
        }
    }

    /** The small storage surface an Android SharedPreferences or an in-memory test provides. */
    interface Store {
        Record read();

        boolean write(Record record);

        void clear();
    }

    /** The never-cleared install-attempt high-water mark. */
    interface HighWaterStore {
        int read();

        boolean write(int value);
    }

    /** The available update manifest, read and cleared under the same lock. */
    interface ManifestStore {
        String read();

        void write(String value);

        void clear();
    }

    private InstallSessionRecord() {
    }

    /** Writes the record, retrying a failed write once before giving up. */
    static boolean persist(Store store, int sessionId, String version) {
        synchronized (LOCK) {
            Record record = new Record(sessionId, version);
            for (int attempt = 0; attempt < WRITE_ATTEMPTS; attempt++) {
                if (store.write(record)) return true;
            }
            return false;
        }
    }

    static Record read(Store store) {
        synchronized (LOCK) {
            return store.read();
        }
    }

    /**
     * Allocates an attempt id above the process sequence, the pending session, and
     * the persisted high-water mark, then persists that mark. The mark survives a
     * process restart, so an id is never reused and an old receipt cannot route as
     * CURRENT after the pending record was cleared. Returns -1 when the mark cannot
     * be persisted.
     */
    static int allocate(Store pendingStore, HighWaterStore highWater, AtomicInteger processSequence) {
        synchronized (LOCK) {
            Record pending = pendingStore.read();
            int pendingSession = pending == null ? 0 : pending.sessionId;
            int highWaterSession = Math.max(highWater.read(), pendingSession);
            int next = Math.max(processSequence.incrementAndGet(), highWaterSession + 1);
            for (int attempt = 0; attempt < WRITE_ATTEMPTS; attempt++) {
                if (highWater.write(next)) return next;
            }
            return -1;
        }
    }

    static String readManifest(ManifestStore store) {
        synchronized (LOCK) {
            return store.read();
        }
    }

    static void writeManifest(ManifestStore store, String value) {
        synchronized (LOCK) {
            store.write(value);
        }
    }

    static void clearManifest(ManifestStore store) {
        synchronized (LOCK) {
            store.clear();
        }
    }

    /**
     * Reads the manifest once, clears it only when it names the receipt's version,
     * and reports whether it was cleared. A newer download cannot be deleted between
     * the read and the clear.
     */
    static boolean clearManifestIfVersion(ManifestStore store, String version) {
        synchronized (LOCK) {
            if (version == null) return false;
            String saved = store.read();
            if (saved == null) return false;
            String savedVersion;
            try {
                savedVersion = UpdateManifest.parse(saved).version();
            } catch (IllegalArgumentException invalid) {
                return false;
            }
            if (!version.equals(savedVersion)) return false;
            store.clear();
            return true;
        }
    }

    /**
     * Reads the record once, clears it only when its session still matches, and
     * returns that record's manifest version. A newer record is never touched.
     */
    static String clearIfMatches(Store store, int sessionId) {
        synchronized (LOCK) {
            Record record = store.read();
            if (record == null || record.sessionId != sessionId) return null;
            store.clear();
            return record.version;
        }
    }

}
