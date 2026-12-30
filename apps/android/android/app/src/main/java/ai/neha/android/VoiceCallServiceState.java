package ai.neha.android;

/**
 * The keep-alive service's start and stop bookkeeping, kept apart from Android
 * so every ordering is unit-tested.
 *
 * <p>The invariant: once Android has been asked for a foreground service with
 * {@code startForegroundService()}, that service must reach {@code
 * startForeground()} before it stops, or the system kills the app. So a stop
 * that arrives while the service is still starting is only remembered; the
 * service promotes itself first and then stops. {@link #start()} and
 * {@link #stop()} are idempotent, and every call happens on the main thread.
 *
 * <p>{@link VoiceCallService} is the host; {@link VoiceCallLifecycle} decides
 * when the shell asks for the keep-alive at all.
 */
final class VoiceCallServiceState {

    /** What the state machine asks its service to do. */
    interface Host {
        /** Android's {@code startForegroundService()}; throws when Android refuses. */
        void startForegroundService();

        /** The live, promoted service's {@code stopSelf(int)}, scoped to its latest start. */
        void stopSelf(int startId);
    }

    private final Host host;
    /** The shell asked for the keep-alive and has not asked to end it since. */
    private boolean startRequested;
    /** A stop arrived that the service has not carried out yet. */
    private boolean stopRequested;
    /** The service's {@code onCreate} ran and its {@code onDestroy} has not. */
    private boolean attached;
    /** {@code startForeground()} succeeded. */
    private boolean promoted;
    /** The most recent {@code onStartCommand} ID Android delivered. */
    private int latestStartId;

    VoiceCallServiceState(Host host) {
        this.host = host;
    }

    /** Whether the shell's last ask is still a start. */
    boolean isRequested() {
        return startRequested;
    }

    /** The shell asks for the keep-alive; repeated asks change nothing until {@link #stop()}. */
    void start() {
        if (startRequested) return;
        startRequested = true;
        stopRequested = false;
        try {
            host.startForegroundService();
        } catch (RuntimeException refused) {
            // Android 12+ ForegroundServiceStartNotAllowedException: the
            // conversation goes on without keep-alive, and a later ask retries.
            startRequested = false;
        }
    }

    /**
     * The shell ends the keep-alive. A promoted service stops at once; a
     * starting one is only remembered, because it must call
     * {@code startForeground()} first; with no service at all only the flag
     * stays, and the next {@link #start()} clears it.
     */
    void stop() {
        if (stopRequested && !startRequested) return;
        startRequested = false;
        stopRequested = true;
        if (attached && promoted) host.stopSelf(latestStartId);
    }

    /** The service's {@code onCreate}. */
    void attached() {
        attached = true;
    }

    /** The service's {@code onDestroy}; nothing is requested until the shell asks again. */
    void detached() {
        attached = false;
        promoted = false;
        startRequested = false;
        latestStartId = 0;
    }

    /**
     * The service's {@code onStartCommand}, after it tried
     * {@code startForeground()} with the given outcome and Android start ID.
     * Returns whether the service must {@code stopSelf(startId)} now: because
     * the promotion failed, or because a stop arrived while it was starting.
     */
    boolean promoted(boolean success, int startId) {
        latestStartId = startId;
        if (!success) {
            // Android refused; a later ask retries.
            startRequested = false;
            promoted = false;
            return true;
        }
        promoted = true;
        return stopRequested;
    }
}
