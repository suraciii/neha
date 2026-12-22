package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.util.ArrayList;
import java.util.List;
import org.junit.Test;

public final class DirectLifecycleTest {

    private static final String HOME = "https://27loajpwfzhrnydt.p2p.neha.invalid";
    private static final String WORK = "https://0123456789abcde2.p2p.neha.invalid";

    /** Every bridge action the state machine asks its host for, in order. */
    private static final class Host implements DirectLifecycle.Host {
        final List<String> events = new ArrayList<>();
        long lastDelay = -1;

        @Override
        public void startBridge(String peerOrigin) {
            events.add("start " + peerOrigin);
        }

        @Override
        public void stopBridge(String peerOrigin) {
            events.add("stop " + peerOrigin);
        }

        @Override
        public void scheduleStop(long delayMs) {
            lastDelay = delayMs;
            events.add("timer " + delayMs);
        }

        @Override
        public void cancelStop() {
            events.add("cancel");
        }
    }

    private static DirectLifecycle machine(Host host) {
        DirectLifecycle lifecycle = new DirectLifecycle(host);
        lifecycle.appForeground();
        return lifecycle;
    }

    @Test
    public void openingADirectSpaceStartsOneBridgeHoweverOftenItIsAsked() {
        Host host = new Host();
        DirectLifecycle lifecycle = machine(host);
        assertEquals(DirectLifecycle.State.IDLE, lifecycle.state());

        lifecycle.want(HOME);
        lifecycle.want(HOME);
        lifecycle.appForeground();
        assertEquals(DirectLifecycle.State.STARTING, lifecycle.state());
        assertEquals(HOME, lifecycle.peerOrigin());
        assertEquals(list("start " + HOME), host.events);

        assertTrue(lifecycle.started(HOME));
        assertEquals(DirectLifecycle.State.RUNNING, lifecycle.state());
        assertTrue(lifecycle.isRunning(HOME));
        lifecycle.want(HOME);
        lifecycle.appForeground();
        assertEquals(list("start " + HOME), host.events);
    }

    @Test
    public void theBridgeStopsTwentySecondsAfterTheAppIsPaused() {
        Host host = new Host();
        DirectLifecycle lifecycle = machine(host);
        lifecycle.want(HOME);
        assertTrue(lifecycle.started(HOME));

        lifecycle.appBackground();
        assertEquals(DirectLifecycle.State.GRACE, lifecycle.state());
        assertEquals(20_000L, host.lastDelay);
        assertTrue(lifecycle.isRunning(HOME));

        // A timer that arrives late, after a stop already happened, is inert.
        lifecycle.timerFired();
        assertEquals(DirectLifecycle.State.IDLE, lifecycle.state());
        assertNull(lifecycle.peerOrigin());
        assertEquals(DirectLifecycle.DEFAULT_GRACE_MS, 20_000L);
        lifecycle.timerFired();
        assertEquals(list("start " + HOME, "timer 20000", "stop " + HOME), host.events);

        // Coming back restarts the bridge for the Space still on screen.
        lifecycle.appForeground();
        assertEquals(DirectLifecycle.State.STARTING, lifecycle.state());
        assertTrue(lifecycle.started(HOME));
        assertEquals(DirectLifecycle.State.RUNNING, lifecycle.state());
        assertEquals(list("start " + HOME, "timer 20000", "stop " + HOME, "start " + HOME), host.events);
    }

    @Test
    public void returningBeforeTheGraceEndsKeepsTheBridge() {
        Host host = new Host();
        DirectLifecycle lifecycle = machine(host);
        lifecycle.want(HOME);
        assertTrue(lifecycle.started(HOME));

        lifecycle.appBackground();
        lifecycle.appForeground();
        assertEquals(DirectLifecycle.State.RUNNING, lifecycle.state());
        lifecycle.timerFired();
        assertEquals(DirectLifecycle.State.RUNNING, lifecycle.state());
        assertEquals(list("start " + HOME, "timer 20000", "cancel"), host.events);
    }

    @Test
    public void theGracePeriodIsTheHostsToDefine() {
        Host host = new Host();
        DirectLifecycle lifecycle = new DirectLifecycle(host, 5);
        lifecycle.appForeground();
        lifecycle.want(HOME);
        assertTrue(lifecycle.started(HOME));
        lifecycle.appBackground();
        assertEquals(5L, host.lastDelay);
    }

    @Test
    public void leavingTheSpaceStopsTheBridgeAtOnceAndNothingRestartsIt() {
        Host host = new Host();
        DirectLifecycle lifecycle = machine(host);
        lifecycle.want(HOME);
        assertTrue(lifecycle.started(HOME));
        lifecycle.appBackground();

        lifecycle.leave();
        assertEquals(DirectLifecycle.State.IDLE, lifecycle.state());
        assertNull(lifecycle.wanted());
        assertFalse(lifecycle.isRunning(HOME));
        assertEquals(list("start " + HOME, "timer 20000", "cancel", "stop " + HOME), host.events);

        lifecycle.appForeground();
        lifecycle.appBackground();
        lifecycle.timerFired();
        assertEquals(list("start " + HOME, "timer 20000", "cancel", "stop " + HOME), host.events);
    }

    @Test
    public void switchingSpacesStopsTheOldBridgeBeforeStartingTheNewOne() {
        Host host = new Host();
        DirectLifecycle lifecycle = machine(host);
        lifecycle.want(HOME);
        assertTrue(lifecycle.started(HOME));
        lifecycle.want(WORK);
        assertEquals(DirectLifecycle.State.STARTING, lifecycle.state());
        assertEquals(WORK, lifecycle.peerOrigin());
        assertTrue(lifecycle.started(WORK));
        assertEquals(DirectLifecycle.State.RUNNING, lifecycle.state());
        assertFalse(lifecycle.isRunning(HOME));
        assertEquals(list("start " + HOME, "stop " + HOME, "start " + WORK), host.events);
    }

    @Test
    public void aBridgeThatComesUpAfterTheUserLeftIsHandedBackToBeStopped() {
        Host host = new Host();
        DirectLifecycle lifecycle = machine(host);
        lifecycle.want(HOME);
        lifecycle.leave();
        assertEquals(DirectLifecycle.State.STARTING, lifecycle.state());
        assertFalse(lifecycle.started(HOME));
        assertEquals(DirectLifecycle.State.IDLE, lifecycle.state());
        assertEquals(list("start " + HOME), host.events);

        // A stale report for another Space is refused the same way.
        lifecycle.want(WORK);
        assertFalse(lifecycle.started(HOME));
        assertEquals(DirectLifecycle.State.STARTING, lifecycle.state());
        assertEquals(WORK, lifecycle.peerOrigin());
    }

    @Test
    public void aFailedStartIsRetriedOnTheNextForeground() {
        Host host = new Host();
        DirectLifecycle lifecycle = machine(host);
        lifecycle.want(HOME);
        lifecycle.startFailed(HOME);
        assertEquals(DirectLifecycle.State.IDLE, lifecycle.state());
        assertEquals(HOME, lifecycle.wanted());
        lifecycle.startFailed(HOME);
        assertEquals(DirectLifecycle.State.IDLE, lifecycle.state());
        lifecycle.appForeground();
        assertEquals(DirectLifecycle.State.STARTING, lifecycle.state());
        assertEquals(list("start " + HOME, "start " + HOME), host.events);
    }

    @Test
    public void aStartThatFinishesInTheBackgroundStillGetsOnlyTheGracePeriod() {
        Host host = new Host();
        DirectLifecycle lifecycle = machine(host);
        lifecycle.want(HOME);
        lifecycle.appBackground();
        assertEquals(DirectLifecycle.State.STARTING, lifecycle.state());
        assertTrue(lifecycle.started(HOME));
        assertEquals(DirectLifecycle.State.GRACE, lifecycle.state());
        assertEquals(20_000L, host.lastDelay);
        lifecycle.timerFired();
        assertEquals(DirectLifecycle.State.IDLE, lifecycle.state());
        assertEquals(list("start " + HOME, "timer 20000", "stop " + HOME), host.events);
    }

    @Test
    public void aColdStartFromANotificationPairsUpBeforeTheActivityResumes() {
        Host host = new Host();
        DirectLifecycle lifecycle = new DirectLifecycle(host);
        assertEquals(DirectLifecycle.State.IDLE, lifecycle.state());
        // onCreate opens the Space before onResume reports the foreground.
        lifecycle.want(HOME);
        assertEquals(DirectLifecycle.State.STARTING, lifecycle.state());
        lifecycle.appForeground();
        assertTrue(lifecycle.started(HOME));
        assertEquals(DirectLifecycle.State.RUNNING, lifecycle.state());
        assertEquals(list("start " + HOME), host.events);
    }

    private static List<String> list(String... events) {
        return java.util.Arrays.asList(events);
    }

    @Test
    public void aLostBridgeIsRestartedOnTheNextForegroundWithoutAStop() {
        Host host = new Host();
        DirectLifecycle lifecycle = machine(host);
        lifecycle.want(HOME);
        assertTrue(lifecycle.started(HOME));
        lifecycle.appBackground();
        // The host could not install the bridge's cookies; it is gone already.
        lifecycle.lost(HOME);
        assertEquals(DirectLifecycle.State.IDLE, lifecycle.state());
        assertFalse(lifecycle.isRunning(HOME));
        assertEquals(HOME, lifecycle.wanted());
        lifecycle.lost(WORK);
        lifecycle.appForeground();
        assertEquals(DirectLifecycle.State.STARTING, lifecycle.state());
        assertEquals(list("start " + HOME, "timer 20000", "cancel", "start " + HOME), host.events);
    }
}

