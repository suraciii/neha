package ai.neha.android;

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
