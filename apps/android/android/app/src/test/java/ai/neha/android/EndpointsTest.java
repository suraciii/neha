package ai.neha.android;

import static org.junit.Assert.assertEquals;

import org.junit.Test;

public final class EndpointsTest {

    @Test
    public void encodesSpacesAsPercent20NotPlusAndEncodesSlashes() {
        assertEquals(
            "/api/host/connect/my%20device%2F1/poll",
            Endpoints.Host.connectByDevicePoll("my device/1")
        );
        assertEquals(
            "/api/host/oauth/corp%20id%2F..%2Fadmin/start",
            Endpoints.Host.oauthByProviderStart("corp id/../admin")
        );
    }

    @Test
    public void encodesUtf8AsUppercaseHexAndPreservesRfc3986UnreservedChars() {
        assertEquals(
            "/api/widgets/assets/AZaz09-._~",
            Endpoints.Space.widgetsAssetsByName("AZaz09-._~")
        );
        assertEquals(
            "/api/widgets/assets/%E4%B8%AD%E6%96%87%2B%3F%23%25",
            Endpoints.Space.widgetsAssetsByName("\u4e2d\u6587+?#%")
        );
    }

    @Test
    public void exposesPushRelaySubRoutesAndEncodesChannelIds() {
        assertEquals("/channels", Endpoints.PushRelay.CHANNELS);
        assertEquals("/stream", Endpoints.PushRelay.STREAM);
        assertEquals("/poll", Endpoints.PushRelay.POLL);
        assertEquals("/ack", Endpoints.PushRelay.ACK);
        assertEquals(
            "/channels/chan%201%2F2",
            Endpoints.PushRelay.channelsByChannelId("chan 1/2")
        );
        assertEquals(
            "/push/chan%201%2F2",
            Endpoints.PushRelay.pushByChannelId("chan 1/2")
        );
    }
}
