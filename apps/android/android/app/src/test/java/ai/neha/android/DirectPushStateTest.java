package ai.neha.android;

import static org.junit.Assert.assertEquals;

import org.junit.Test;

public final class DirectPushStateTest {

    @Test
    public void aDirectEndpointWaitsForTheNextForegroundBridge() {
        assertEquals(
            DirectPushState.Subscription.PENDING,
            DirectPushState.afterEndpoint(true, false)
        );
        assertEquals(
            DirectPushState.Subscription.ACTIVE,
            DirectPushState.afterEndpoint(true, true)
        );
    }

    @Test
    public void hostedEndpointsKeepTheirImmediateSuccessOrFailure() {
        assertEquals(
            DirectPushState.Subscription.ACTIVE,
            DirectPushState.afterEndpoint(false, true)
        );
        assertEquals(
            DirectPushState.Subscription.FAILED,
            DirectPushState.afterEndpoint(false, false)
        );
    }
}
