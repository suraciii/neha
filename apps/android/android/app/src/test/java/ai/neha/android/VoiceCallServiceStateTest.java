package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import org.junit.Test;

public final class VoiceCallServiceStateTest {

    /** Every Android call the state machine asks for, in order. */
    private static final class Host implements VoiceCallServiceState.Host {
        final List<String> calls = new ArrayList<>();
        boolean refuseStart;

        @Override
        public void startForegroundService() {
            if (refuseStart) throw new IllegalStateException("ForegroundServiceStartNotAllowedException");
            calls.add("startForegroundService");
        }

        @Override
        public void stopSelf(int startId) {
            calls.add("stopSelf:" + startId);
        }
    }

    /** Android's own sequence for a service that comes up: onCreate, then a good promotion. */
    private static void comesUpPromoted(VoiceCallServiceState state, int startId) {
        state.attached();
        assertFalse(state.promoted(true, startId));
    }

    private static List<String> list(String... calls) {
        return Arrays.asList(calls);
    }

    @Test
    public void aStartThenStopInTheSameTurnPromotesFirstAndStopsAfterwards() {
        Host host = new Host();
        VoiceCallServiceState state = new VoiceCallServiceState(host);
        state.start();
        // The page closes the conversation before the service's onStartCommand
        // runs. Nothing may stop the service before it has promoted, or the
        // system kills the app for a startForeground() that never happened.
        state.stop();
        assertEquals(list("startForegroundService"), host.calls);
        assertFalse(state.isRequested());

        state.attached();
        assertTrue(state.promoted(true, 1));
        assertEquals(list("startForegroundService"), host.calls);
        state.detached();
        assertFalse(state.isRequested());
    }

    @Test
    public void aRunningServiceStopsWithItsStartIdAndComesBackOnTheNextStart() {
        Host host = new Host();
        VoiceCallServiceState state = new VoiceCallServiceState(host);
        state.start();
        comesUpPromoted(state, 1);

        state.stop();
        assertEquals(list("startForegroundService", "stopSelf:1"), host.calls);

        // Stop and start in one turn: the old instance's onDestroy lands after
        // the new ask, and the new instance still comes up and stays.
        state.start();
        assertTrue(state.isRequested());
        state.detached();
        comesUpPromoted(state, 2);
        assertEquals(list("startForegroundService", "stopSelf:1", "startForegroundService"), host.calls);
    }

    @Test
    public void aQuickRestartOnTheSameInstanceIsNotStoppedByTheOlderStartId() {
        Host host = new Host();
        VoiceCallServiceState state = new VoiceCallServiceState(host);
        state.start();
        comesUpPromoted(state, 1);

        // Android may deliver the restart before the old instance's onDestroy.
        // stopSelf(1) must not cancel the service after start ID 2 arrives.
        state.stop();
        state.start();
        assertFalse(state.promoted(true, 2));
        assertEquals(list("startForegroundService", "stopSelf:1", "startForegroundService"), host.calls);

        state.stop();
        assertEquals(
            list("startForegroundService", "stopSelf:1", "startForegroundService", "stopSelf:2"),
            host.calls
        );
    }

    @Test
    public void aStopWithoutAServiceOnlyLeavesAFlagThatTheNextStartClears() {
        Host host = new Host();
        VoiceCallServiceState state = new VoiceCallServiceState(host);
        state.stop();
        state.stop();
        assertTrue(host.calls.isEmpty());

        state.start();
        comesUpPromoted(state, 1);
        assertTrue(state.isRequested());
        assertEquals(list("startForegroundService"), host.calls);
    }

    @Test
    public void repeatedStopsStopARunningServiceOnce() {
        Host host = new Host();
        VoiceCallServiceState state = new VoiceCallServiceState(host);
        state.start();
        comesUpPromoted(state, 1);
        state.stop();
        state.stop();
        state.stop();
        assertEquals(list("startForegroundService", "stopSelf:1"), host.calls);
    }

    @Test
    public void repeatedStartsAskAndroidOnce() {
        Host host = new Host();
        VoiceCallServiceState state = new VoiceCallServiceState(host);
        state.start();
        state.start();
        comesUpPromoted(state, 1);
        state.start();
        assertEquals(list("startForegroundService"), host.calls);
    }

    @Test
    public void aRefusedStartIsRetriedByTheNextAsk() {
        Host host = new Host();
        host.refuseStart = true;
        VoiceCallServiceState state = new VoiceCallServiceState(host);
        state.start();
        assertFalse(state.isRequested());
        // A stop after a refused start has nothing to stop.
        state.stop();
        assertTrue(host.calls.isEmpty());

        host.refuseStart = false;
        state.start();
        assertTrue(state.isRequested());
        comesUpPromoted(state, 1);
        assertEquals(list("startForegroundService"), host.calls);
    }

    @Test
    public void aPromotionAndroidRefusesStopsTheServiceAndAllowsALaterRetry() {
        Host host = new Host();
        VoiceCallServiceState state = new VoiceCallServiceState(host);
        state.start();
        state.attached();
        assertTrue(state.promoted(false, 1));
        assertEquals(list("startForegroundService"), host.calls);
        assertFalse(state.isRequested());
        state.detached();

        state.start();
        comesUpPromoted(state, 2);
        assertEquals(list("startForegroundService", "startForegroundService"), host.calls);
    }

    @Test
    public void aServiceTheSystemStopsIsAskedForAgainOnTheNextResume() {
        Host host = new Host();
        VoiceCallServiceState state = new VoiceCallServiceState(host);
        state.start();
        comesUpPromoted(state, 1);
        // The User stops the service from the system's active-apps list.
        state.detached();
        assertFalse(state.isRequested());

        state.start();
        comesUpPromoted(state, 2);
        assertEquals(list("startForegroundService", "startForegroundService"), host.calls);
    }

    @Test
    public void aStopDuringPromotionStopsRightAfterIt() {
        Host host = new Host();
        VoiceCallServiceState state = new VoiceCallServiceState(host);
        state.start();
        state.attached();
        // The stop lands between onCreate and the promotion's outcome: not
        // promoted yet, so stopSelf() waits for onStartCommand's verdict.
        state.stop();
        assertTrue(host.calls.equals(list("startForegroundService")));
        assertTrue(state.promoted(true, 1));
        assertEquals(list("startForegroundService"), host.calls);
    }
}
