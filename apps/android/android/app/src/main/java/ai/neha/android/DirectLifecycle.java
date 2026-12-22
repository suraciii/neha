package ai.neha.android;

/**
 * When one direct Space's local bridge runs.
 *
 * <p>The bridge is foreground-only and on demand: it starts when the user
 * opens the direct Space, keeps running through short trips to the background,
 * and stops {@link #DEFAULT_GRACE_MS} after the app is paused so its socket
 * is released without a foreground service. Coming back restarts it, and so
 * does a notification tap that cold-starts the app. Leaving the Space for the
 * chooser or another Space stops it at once.
 *
 * <p>All calls happen on the main thread. Time is the host's: it schedules
 * one timer and reports it through {@link #timerFired()}, so a unit test
 * drives the grace period without sleeping.
 */
final class DirectLifecycle {

    enum State {
        IDLE,
        STARTING,
        RUNNING,
        GRACE
    }

    static final long DEFAULT_GRACE_MS = 20_000L;

    interface Host {
        void startBridge(String peerOrigin);

        void stopBridge(String peerOrigin);

        void scheduleStop(long delayMs);

        void cancelStop();
    }

    private final Host host;
    private final long graceMs;
    private State state = State.IDLE;
    private String peerOrigin;
    private String wanted;
    private boolean foregrounded;
    private boolean stopScheduled;

    DirectLifecycle(Host host) {
        this(host, DEFAULT_GRACE_MS);
    }

    DirectLifecycle(Host host, long graceMs) {
        this.host = host;
        this.graceMs = graceMs;
    }

    State state() {
        return state;
    }

    /** The Space whose bridge is starting, running, or in its grace period. */
    String peerOrigin() {
        return peerOrigin;
    }

    /** The Space the user is looking at, whether or not its bridge runs. */
    String wanted() {
        return wanted;
    }

    boolean isForeground() {
        return foregrounded;
    }

    /** Whether {@code origin}'s bridge is up and may be used right now. */
    boolean isRunning(String origin) {
        return origin != null && origin.equals(peerOrigin) && (state == State.RUNNING || state == State.GRACE);
    }

    /** The user opened or returned to the direct Space {@code origin}. */
    void want(String origin) {
        if (origin == null) {
            leave();
            return;
        }
        wanted = origin;
        if (origin.equals(peerOrigin)) {
            if (state == State.GRACE && foregrounded) resume();
            return;
        }
        // Another direct Space: the previous bridge has no reason to stay.
        stopCurrent();
        start(origin);
    }

    /** The direct Space is no longer shown; its bridge must not outlive it. */
    void leave() {
        wanted = null;
        if (state != State.IDLE) stopCurrent();
    }

    void appForeground() {
        foregrounded = true;
        if (state == State.GRACE) {
            resume();
        } else if (state == State.IDLE && wanted != null) {
            start(wanted);
        }
    }

    void appBackground() {
        foregrounded = false;
        if (state == State.RUNNING) {
            scheduleStop();
            state = State.GRACE;
        }
        // A start still in flight gets the same grace once it reports.
    }

    /**
     * The host reports {@code origin}'s bridge is up. Returns whether the
     * host may keep it; {@code false} means the bridge came up for a Space the
     * user has left, so the host must stop it again.
     */
    boolean started(String origin) {
        if (state != State.STARTING || !origin.equals(peerOrigin)) return false;
        if (wanted == null || !wanted.equals(origin)) {
            // The start has reported, so nothing is in flight any more.
            cancelTimer();
            peerOrigin = null;
            state = State.IDLE;
            return false;
        }
        if (foregrounded) {
            state = State.RUNNING;
        } else {
            scheduleStop();
            state = State.GRACE;
        }
        return true;
    }

    /** The host reports the start failed; the next foreground tries again. */
    void startFailed(String origin) {
        if (state != State.STARTING || !origin.equals(peerOrigin)) return;
        peerOrigin = null;
        state = State.IDLE;
    }

    /**
     * The host lost a bridge that was up, for example one whose cookies could
     * not be installed. Nothing is stopped by the host's doing, so only the
     * bookkeeping changes; the next foreground starts it again.
     */
    void lost(String origin) {
        if (!origin.equals(peerOrigin) || (state != State.RUNNING && state != State.GRACE)) return;
        cancelTimer();
        peerOrigin = null;
        state = State.IDLE;
    }

    /** The grace timer fired: the bridge stops and the socket is released. */
    void timerFired() {
        stopScheduled = false;
        if (state == State.GRACE) stopCurrent();
    }

    private void start(String origin) {
        peerOrigin = origin;
        state = State.STARTING;
        host.startBridge(origin);
    }

    private void resume() {
        cancelTimer();
        state = State.RUNNING;
    }

    private void scheduleStop() {
        if (stopScheduled) return;
        stopScheduled = true;
        host.scheduleStop(graceMs);
    }

    private void cancelTimer() {
        if (!stopScheduled) return;
        stopScheduled = false;
        host.cancelStop();
    }

    private void stopCurrent() {
        cancelTimer();
        if (state == State.RUNNING || state == State.GRACE) {
            String previous = peerOrigin;
            peerOrigin = null;
            state = State.IDLE;
            host.stopBridge(previous);
        } else if (state != State.STARTING) {
            peerOrigin = null;
            state = State.IDLE;
        }
        // A start in flight is stopped the moment it reports through started().
    }
}
