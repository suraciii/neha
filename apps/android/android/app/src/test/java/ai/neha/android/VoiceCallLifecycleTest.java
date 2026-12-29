package ai.neha.android;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class VoiceCallLifecycleTest {

    /** A fresh lifecycle in the foreground with the microphone granted. */
    private static VoiceCallLifecycle ready() {
        VoiceCallLifecycle lifecycle = new VoiceCallLifecycle();
        lifecycle.appForeground();
        lifecycle.microphonePermission(true);
        assertFalse(lifecycle.wantsService());
        return lifecycle;
    }

    @Test
    public void aStartedConversationWantsTheServiceAndAnEndedOneStopsWantingIt() {
        VoiceCallLifecycle lifecycle = ready();
        lifecycle.started();
        assertTrue(lifecycle.isCallActive());
        assertTrue(lifecycle.wantsService());
        // Asking again is the host's idempotent business; the answer stays yes.
        lifecycle.appForeground();
        assertTrue(lifecycle.wantsService());

        assertFalse(lifecycle.ended());
        assertFalse(lifecycle.isCallActive());
        assertFalse(lifecycle.wantsService());
    }

    @Test
    public void aStartBeforeTheMicrophonePermissionWaitsForIt() {
        VoiceCallLifecycle lifecycle = new VoiceCallLifecycle();
        lifecycle.appForeground();
        lifecycle.microphonePermission(false);
        lifecycle.started();
        assertFalse(lifecycle.wantsService());

        // The User allows the microphone in Android's prompt.
        lifecycle.microphonePermission(true);
        assertTrue(lifecycle.wantsService());

        // Revoking it mid-conversation must not ask for the service again.
        lifecycle.microphonePermission(false);
        assertFalse(lifecycle.wantsService());
        assertTrue(lifecycle.isCallActive());
    }

    @Test
    public void aStartWhileBackgroundedWaitsForTheResume() {
        VoiceCallLifecycle lifecycle = ready();
        lifecycle.appBackground();
        lifecycle.started();
        lifecycle.microphonePermission(true);
        assertFalse(lifecycle.wantsService());

        lifecycle.appForeground();
        assertTrue(lifecycle.wantsService());
    }

    @Test
    public void pausingKeepsTheSpaceRunningOnlyWhileAConversationIsLive() {
        VoiceCallLifecycle lifecycle = ready();
        lifecycle.started();
        assertTrue(lifecycle.appBackground());
        assertTrue(lifecycle.isCallActive());

        // Ending the conversation from the notification while still paused
        // hands the deferred background treatment back to the host, once.
        assertTrue(lifecycle.ended());
        assertFalse(lifecycle.ended());
        assertFalse(lifecycle.appBackground());

        // A new conversation arms it again.
        lifecycle.appForeground();
        lifecycle.started();
        assertTrue(lifecycle.appBackground());
        assertTrue(lifecycle.ended());
    }

    @Test
    public void resumingClearsTheDeferredPauseSoALaterEndPausesNothing() {
        VoiceCallLifecycle lifecycle = ready();
        lifecycle.started();
        assertTrue(lifecycle.appBackground());
        lifecycle.appForeground();
        assertFalse(lifecycle.ended());
    }

    @Test
    public void anEndWithoutAStartIsInert() {
        VoiceCallLifecycle lifecycle = ready();
        assertFalse(lifecycle.ended());
        assertFalse(lifecycle.isCallActive());
        lifecycle.appBackground();
        assertFalse(lifecycle.ended());
    }

    @Test
    public void aSecondStartDuringTheSameConversationChangesNothing() {
        VoiceCallLifecycle lifecycle = ready();
        lifecycle.started();
        assertTrue(lifecycle.appBackground());
        lifecycle.started();
        assertTrue(lifecycle.isCallActive());
        assertFalse(lifecycle.wantsService());
        lifecycle.appForeground();
        assertTrue(lifecycle.wantsService());
        // The resume already settled the deferred pause, so this end pauses nothing.
        assertFalse(lifecycle.ended());
        assertFalse(lifecycle.isCallActive());
    }
}
