package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.Base64;
import org.junit.Test;

public final class DirectGrantTest {

    private static final long NOW = 1_800_000_000L;
    private static final long DAY = 24L * 60 * 60;
    private static final String GATE = "_neha_bridge_gate=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopq";
    private static final String BRIDGE_URL = "http://neha-peer-27loajpwfzhrnydt.localhost:54321";

    /** A relay grant the Space signs, expiring at {@code expiresAt}. */
    private static String grant(long expiresAt) {
        byte[] bytes = new byte[32 + 8 + 16 + 64];
        for (int index = 0; index < 32; index++) bytes[index] = (byte) (index + 1);
        for (int index = 0; index < 8; index++) bytes[32 + index] = (byte) (expiresAt >>> (56 - 8 * index));
        for (int index = 0; index < 80; index++) bytes[40 + index] = (byte) (0xa0 + index);
        return "neha-grant/1:" + Base64.getUrlEncoder().withoutPadding().encodeToString(bytes);
    }

    /** A socket whose bytes the test owns. */
    private static final class FakeSocket extends Socket {
        private final ByteArrayInputStream in;
        final ByteArrayOutputStream out = new ByteArrayOutputStream();

        FakeSocket(String response) {
            in = new ByteArrayInputStream(response.getBytes(StandardCharsets.ISO_8859_1));
        }

        @Override
        public void setSoTimeout(int timeout) {}

        @Override
        public InputStream getInputStream() {
            return in;
        }

        @Override
        public OutputStream getOutputStream() {
            return out;
        }
    }

    /** Serves canned answers and keeps the last request for inspection. */
    private static final class Opener implements BridgeHttp.Opener {
        private final String response;
        FakeSocket last;

        Opener(String response) {
            this.response = response;
        }

        @Override
        public Socket open(int port, int timeoutMs) {
            last = new FakeSocket(response);
            return last;
        }

        String request() {
            return new String(last.out.toByteArray(), StandardCharsets.ISO_8859_1);
        }
    }

    private static BridgeInfo bridge() {
        return BridgeInfo.of(BRIDGE_URL, GATE, "https://27loajpwfzhrnydt.p2p.neha.invalid");
    }

    private static String answer(int status, String body) {
        return "HTTP/1.1 " + status + " X\r\nContent-Type: application/json\r\nContent-Length: "
            + body.getBytes(StandardCharsets.UTF_8).length + "\r\n\r\n" + body;
    }

    @Test
    public void onlyAGrantInsideItsLastTenDaysIsDue() {
        assertFalse(DirectGrant.needsRenewal(grant(NOW + 30 * DAY), NOW));
        assertFalse(DirectGrant.needsRenewal(grant(NOW + DirectGrant.RENEW_MARGIN_SECONDS), NOW));
        assertTrue(DirectGrant.needsRenewal(grant(NOW + DirectGrant.RENEW_MARGIN_SECONDS - 1), NOW));
        assertTrue(DirectGrant.needsRenewal("  " + grant(NOW - 1) + "\n", NOW));
        assertEquals(Long.valueOf(NOW + 30 * DAY), DirectGrant.grantExpiry(grant(NOW + 30 * DAY)));

        // A static relay token, a damaged grant, and a grant from beyond the
        // calendar a long can name are never renewed.
        assertFalse(DirectGrant.needsRenewal("relay-secret-123", NOW));
        assertFalse(DirectGrant.needsRenewal(DirectTargetTest.target().relayToken(), NOW));
        assertFalse(DirectGrant.needsRenewal("neha-grant/1:abc", NOW));
        assertFalse(DirectGrant.needsRenewal("neha-connect/1:abc", NOW));
        assertFalse(DirectGrant.needsRenewal(null, NOW));
        assertFalse(DirectGrant.needsRenewal(grant(-1), NOW));
    }

    @Test
    public void renewalCarriesTheBridgeCookiesToTheSpaceAndReturnsOnlyAGrant() throws Exception {
        String renewed = grant(NOW + 30 * DAY);
        Opener opener = new Opener(answer(200, "{\"relay_token\":\"" + renewed + "\",\"expires_at\":" + (NOW + 30 * DAY) + "}"));
        String cookies = GATE + "; neha_host=s3ssion";
        assertEquals(renewed, DirectGrant.renew(bridge(), cookies, opener, 500));
        String request = opener.request();
        assertTrue(request, request.startsWith("POST /api/host/direct/renew-grant HTTP/1.1\r\n"));
        assertTrue(request, request.contains("Host: neha-peer-27loajpwfzhrnydt.localhost:54321\r\n"));
        assertTrue(request, request.contains("Origin: " + BRIDGE_URL + "\r\n"));
        assertTrue(request, request.contains("Cookie: " + cookies + "\r\n"));
        assertTrue(request, request.contains("Content-Type: application/json\r\n"));
        assertTrue(request, request.endsWith("{}"));

        // A relay without signed tickets and a refusal both mean no new grant.
        assertNull(DirectGrant.renew(bridge(), cookies, new Opener("HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n"), 500));
        assertNull(DirectGrant.renew(bridge(), cookies, new Opener(answer(403, "{\"code\":\"forbidden\"}")), 500));
        // An oversized answer is refused without echoing any of it.
        String huge = "{\"relay_token\":\"" + renewed + "\",\"pad\":\"" + new String(new char[20_000]).replace("\0", "x") + "\"}";
        IOException tooLarge = assertThrows(IOException.class, () -> DirectGrant.renew(bridge(), cookies, new Opener(answer(200, huge)), 500));
        assertFalse(tooLarge.getMessage().contains(renewed));
    }

    @Test
    public void onlyAGrantInTheAnswerIsHandedBack() {
        String renewed = grant(NOW + 30 * DAY);
        assertEquals(renewed, DirectGrant.renewedToken("{\"relay_token\":\"" + renewed + "\",\"expires_at\":1}"));
        assertNull(DirectGrant.renewedToken("{\"relay_token\":\"relay-secret-123\",\"expires_at\":1}"));
        assertNull(DirectGrant.renewedToken("{\"relay_token\":5}"));
        assertNull(DirectGrant.renewedToken("{}"));
        assertNull(DirectGrant.renewedToken("not json"));
    }

    @Test
    public void theRenewedGrantReplacesOnlyTheRelayTokenOfTheSavedRecord() throws Exception {
        String renewed = grant(NOW + 30 * DAY);
        DirectTarget before = DirectTargetTest.target();
        DirectTarget after = before.withRelayToken(renewed);
        assertEquals(renewed, after.relayToken());
        assertEquals(before.endpointId(), after.endpointId());
        assertEquals(before.hints(), after.hints());
        assertEquals(before.relayUrl(), after.relayUrl());
        assertEquals(before.cookieName(), after.cookieName());
        // The saved shape round-trips through the record the store keeps.
        DirectRecord record = new DirectRecord(DirectTargetTest.TOKEN, before.cookieName(), after);
        DirectRecord restored = DirectRecord.fromJson(record.toJson());
        assertEquals(renewed, restored.target().relayToken());
        assertEquals(DirectTargetTest.TOKEN, restored.token());
        assertEquals(record.peerOrigin(), restored.peerOrigin());
        assertEquals(renewed, record.withTarget(after).target().relayToken());
        // Neither the grant nor the session reaches a textual description.
        assertFalse(after.toString().contains(renewed));
        assertFalse(record.toString().contains(renewed));
        assertFalse(record.toString().contains(DirectTargetTest.TOKEN));
    }
    @Test
    public void a_grant_reports_the_wait_before_its_renewal_window() {
        assertEquals(-1, DirectGrant.renewalDelayMillis("relay-static-token", NOW));
        assertEquals(-1, DirectGrant.renewalDelayMillis(null, NOW));
        assertEquals(-1, DirectGrant.renewalDelayMillis("neha-grant/1:not-a-grant", NOW));
        assertEquals(
            5L * DAY * 1000,
            DirectGrant.renewalDelayMillis(grant(NOW + 15 * DAY), NOW)
        );
        assertEquals(0, DirectGrant.renewalDelayMillis(grant(NOW + 5 * DAY), NOW));
        assertEquals(0, DirectGrant.renewalDelayMillis(grant(NOW - 1), NOW));
    }

}
