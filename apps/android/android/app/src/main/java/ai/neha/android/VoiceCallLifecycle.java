package ai.neha.android;

/**
 * When the shell keeps the app alive for a live voice conversation.
 *
 * <p>The Space page reports a conversation's start and end over the
 * write-only {@code nehaVoiceCall} channel ({@link VoiceCallSignal}). While
 * one is active the shell leaves the Space WebView and a direct Space's
 * bridge running through {@code onPause}, so the microphone and the socket
 * survive a trip to the background, and asks {@link VoiceCallService} to
 * keep the process alive. The conversation ends when the page says so or the
 * User taps the notification's Hang up action.
 *
 * <p>The service may start only while the app is in the foreground with the
 * microphone permission granted: Android 12+ refuses a background start and
 * Android 14+ throws without {@code RECORD_AUDIO}. A start that arrives
 * earlier waits for the permission result or the next resume.
 *
 * <p>All calls happen on the main thread. The class holds facts and answers
 * questions; the host performs the side effects, so a unit test drives every
 * path without Android.
 */
final class VoiceCallLifecycle {

    private boolean callActive;
    private boolean foreground;
    private boolean microphoneGranted;
    /** onPause kept the WebView and bridge running; the end of the call must pause them. */
    private boolean deferredPause;

    /** The page reports a conversation opened. */
    void started() {
        callActive = true;
    }

    /**
     * The conversation ended, by the page or by the notification. Returns
     * whether the host must now apply the background treatment it deferred:
     * the app was paused with the conversation live and has not resumed.
     */
    boolean ended() {
        callActive = false;
        boolean deferred = deferredPause;
        deferredPause = false;
        return deferred;
    }

    /** The activity pauses; returns whether the Space WebView and the direct bridge keep running. */
    boolean appBackground() {
        foreground = false;
        deferredPause = callActive;
        return deferredPause;
    }

    /** The activity resumes; a pause it deferred no longer needs applying. */
    void appForeground() {
        foreground = true;
        deferredPause = false;
    }

    /** The host read the microphone permission; refreshed from Android on every turn. */
    void microphonePermission(boolean granted) {
        microphoneGranted = granted;
    }

    boolean isCallActive() {
        return callActive;
    }

    /** Whether the host must ask the service to start now; the ask is idempotent. */
    boolean wantsService() {
        return callActive && foreground && microphoneGranted;
    }
}
