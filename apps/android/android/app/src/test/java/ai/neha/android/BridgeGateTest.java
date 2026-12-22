package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.util.ArrayList;
import java.util.List;
import org.junit.Test;

public final class BridgeGateTest {

    private static final String SECRET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopq";
    private static final String OTHER_ENDPOINT =
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    /** Records every write the policy makes, so a leak shows up as a row. */
    private static class RecordingJar implements BridgeGate.CookieJar {
        final List<String> urls = new ArrayList<>();
        final List<String> headers = new ArrayList<>();

        @Override
        public boolean setCookie(String url, String header) {
            urls.add(url);
            headers.add(header);
            return true;
        }
    }

    @Test
    public void installWritesGateAndSessionToTheExactBridgeOriginOnly() {
        RecordingJar jar = new RecordingJar();
        assertTrue(BridgeGate.install(DirectTargetTest.bridge(), DirectTargetTest.record(), jar));
        assertEquals(2, jar.urls.size());
        for (String url : jar.urls) assertEquals(DirectTargetTest.BRIDGE_URL, url);
        assertEquals(
            "_neha_bridge_gate=" + SECRET + "; Path=/; HttpOnly; SameSite=Strict",
            jar.headers.get(0)
        );
        assertEquals(
            "neha_host=" + DirectTargetTest.TOKEN + "; Path=/; HttpOnly; SameSite=Strict; Max-Age=34560000",
            jar.headers.get(1)
        );
    }

    @Test
    public void installRefusesAMismatchedOrMalformedPairAndWritesNothing() {
        RecordingJar jar = new RecordingJar();
        // The record names another Space than the bridge does.
        DirectTarget other = DirectTarget.fromJson("{\"endpoint_id\":\"" + OTHER_ENDPOINT + "\"}");
        assertFalse(BridgeGate.install(DirectTargetTest.bridge(), new DirectRecord(null, null, other), jar));
        // No record means nothing to install; half a session is refused too.
        assertFalse(BridgeGate.install(DirectTargetTest.bridge(), null, jar));
        assertTrue(jar.urls.isEmpty());

        // A Space that does not sign the device in installs the gate alone.
        assertTrue(BridgeGate.install(
            DirectTargetTest.bridge(),
            new DirectRecord(null, null, DirectTargetTest.target()),
            jar
        ));
        assertEquals(1, jar.urls.size());
        assertTrue(jar.headers.get(0).startsWith("_neha_bridge_gate="));
    }

    @Test
    public void aFailedSessionWriteTakesTheGateBackOut() {
        RecordingJar jar = new RecordingJar() {
            @Override
            public boolean setCookie(String url, String header) {
                super.setCookie(url, header);
                return !header.startsWith("neha_host=");
            }
        };
        assertFalse(BridgeGate.install(DirectTargetTest.bridge(), DirectTargetTest.record(), jar));
        // gate, refused session, then the gate goes back out.
        assertEquals(3, jar.headers.size());
        assertTrue(jar.headers.get(1).startsWith("neha_host="));
        assertEquals("_neha_bridge_gate=; Path=/; Max-Age=0", jar.headers.get(2));
        assertEquals(DirectTargetTest.BRIDGE_URL, jar.urls.get(2));
    }

    @Test
    public void descriptorIsCheckedAgainstTheBridgeContract() {
        BridgeInfo bridge = DirectTargetTest.bridge();
        assertEquals(DirectTargetTest.PEER_ORIGIN, bridge.peerOrigin());
        assertEquals("27loajpwfzhrnydt", bridge.slug());
        assertEquals(54321, bridge.port());
        assertEquals("neha-peer-27loajpwfzhrnydt.localhost:54321", bridge.host());
        assertEquals("_neha_bridge_gate=" + SECRET, bridge.gateCookieHeader());
        assertFalse(bridge.toString().contains(SECRET));

        assertThrows(IllegalArgumentException.class, () -> BridgeInfo.of(
            DirectTargetTest.BRIDGE_URL, "_neha_bridge_gate=" + SECRET,
            "https://0123456789abcdef.p2p.neha.invalid"));
        assertThrows(IllegalArgumentException.class, () -> BridgeInfo.of(
            "https://neha-peer-27loajpwfzhrnydt.localhost:54321", "_neha_bridge_gate=" + SECRET,
            DirectTargetTest.PEER_ORIGIN));
        assertThrows(IllegalArgumentException.class, () -> BridgeInfo.of(
            DirectTargetTest.BRIDGE_URL + "/", "_neha_bridge_gate=" + SECRET, DirectTargetTest.PEER_ORIGIN));
        assertThrows(IllegalArgumentException.class, () -> BridgeInfo.of(
            DirectTargetTest.BRIDGE_URL, "_neha_bridge_gate=" + SECRET.substring(1), DirectTargetTest.PEER_ORIGIN));
        assertThrows(IllegalArgumentException.class, () -> BridgeInfo.of(
            DirectTargetTest.BRIDGE_URL, "_neha_other=" + SECRET, DirectTargetTest.PEER_ORIGIN));
        assertThrows(IllegalArgumentException.class, () -> BridgeInfo.of(
            DirectTargetTest.BRIDGE_URL, "_neha_bridge_gate=" + SECRET, "https://27loajpwfzhrnydt.p2p.neha.invalid/"));

        BridgeInfo parsed = BridgeInfo.parse(
            "{\"url\":\"" + DirectTargetTest.BRIDGE_URL + "\",\"gate_cookie\":\"_neha_bridge_gate=" + SECRET
                + "\",\"peer_origin\":\"" + DirectTargetTest.PEER_ORIGIN + "\"}"
        );
        assertEquals(bridge.gateCookieHeader(), parsed.gateCookieHeader());
        assertEquals(bridge.peerOrigin(), parsed.peerOrigin());

        // The native library returns Set-Cookie attributes; the shell keeps
        // only the Cookie header and installs one canonical header itself.
        BridgeInfo nativeAnswer = BridgeInfo.parse(
            "{\"url\":\"" + DirectTargetTest.BRIDGE_URL + "\",\"gate_cookie\":\"_neha_bridge_gate=" + SECRET
                + "; Path=/; HttpOnly; SameSite=Strict\",\"peer_origin\":\"" + DirectTargetTest.PEER_ORIGIN + "\"}"
        );
        assertEquals(bridge.gateCookieHeader(), nativeAnswer.gateCookieHeader());
        assertEquals(
            "_neha_bridge_gate=" + SECRET + "; Path=/; HttpOnly; SameSite=Strict",
            BridgeGate.gateSetCookieHeader(nativeAnswer)
        );
        assertThrows(IllegalArgumentException.class, () -> BridgeInfo.parse("{\"url\":\"http://127.0.0.1:1\"}"));
        assertThrows(IllegalArgumentException.class, () -> BridgeInfo.parse("[]"));
    }

    @Test
    public void onlyAnExactBridgeOriginIsRecognized() {
        assertTrue(BridgeGate.isBridgeOrigin(DirectTargetTest.BRIDGE_URL));
        assertEquals(DirectTargetTest.PEER_ORIGIN, BridgeGate.peerOriginOf(DirectTargetTest.BRIDGE_URL));
        // An origin with anything after it is no origin, but pages under the
        // running bridge still belong to it.
        String[] notOrigins = {
            "http://neha-peer-27loajpwfzhrnydt.localhost:54321/",
            "http://neha-peer-27loajpwfzhrnydt.localhost:54321/x?y=1",
            // Host case never changes the origin.
            "http://NEHA-PEER-27loajpwfzhrnydt.localhost:54321",
            "http://neha-peer-27loajpwfzhrnydt.LOCALHOST:54321",
        };
        for (String url : notOrigins) {
            assertFalse(url, BridgeGate.isBridgeOrigin(url));
            assertNotNull(BridgeGate.requestCookieHeader(DirectTargetTest.bridge(), DirectTargetTest.record(), url));
        }
        String[] refused = {
            "https://neha-peer-27loajpwfzhrnydt.localhost:54321",
            "http://neha-peer-27loajpwfzhrnydt.localhost",
            "http://neha-peer-27loajpwfzhrnydt.localhost:0",
            "http://neha-peer-27loajpwfzhrnydt.localhost:65536",
            "http://neha-peer-27loajpwfzhrnydt.localhost.evil.example:54321",
            "http://neha-peer-27loajpwfzhrnydt.127.0.0.1:54321",
            "http://user@neha-peer-27loajpwfzhrnydt.localhost:54321",
            // 15 characters, and a hex label that is not base32.
            "http://neha-peer-7loajpwfzhrnydt.localhost:54321",
            "http://neha-peer-0123456789abcdef.localhost:54321",
            "http://neha-27loajpwfzhrnydt.localhost:54321",
            "http://127.0.0.1:54321",
            "http://localhost:54321",
            "http://neha-abc123.localhost:7612",
        };
        for (String url : refused) {
            assertFalse(url, BridgeGate.isBridgeOrigin(url));
            assertNull(url, BridgeGate.peerOriginOf(url));
            assertNull(url, BridgeGate.requestCookieHeader(DirectTargetTest.bridge(), DirectTargetTest.record(), url));
        }
    }

    @Test
    public void requestCookiesTravelOnlyToTheBridgeTheyOpen() {
        assertEquals(
            "_neha_bridge_gate=" + SECRET + "; neha_host=" + DirectTargetTest.TOKEN,
            BridgeGate.requestCookieHeader(DirectTargetTest.bridge(), DirectTargetTest.record(), DirectTargetTest.BRIDGE_URL)
        );
        // A page under the bridge origin is still the bridge.
        assertNotNull(BridgeGate.requestCookieHeader(
            DirectTargetTest.bridge(), DirectTargetTest.record(), DirectTargetTest.BRIDGE_URL + "/api/files/1?download=1"));
        // The canonical peer origin, a web Space, and a look-alike host get nothing.
        assertNull(BridgeGate.requestCookieHeader(
            DirectTargetTest.bridge(), DirectTargetTest.record(), DirectTargetTest.PEER_ORIGIN + "/"));
        assertNull(BridgeGate.requestCookieHeader(
            DirectTargetTest.bridge(), DirectTargetTest.record(), "https://pc.ts.net/connect"));
        assertNull(BridgeGate.requestCookieHeader(
            DirectTargetTest.bridge(), DirectTargetTest.record(), "http://neha-peer-27loajpwfzhrnydt.localhost:54322/"));
        assertNull(BridgeGate.requestCookieHeader(null, DirectTargetTest.record(), DirectTargetTest.BRIDGE_URL));
        assertEquals(
            "_neha_bridge_gate=" + SECRET,
            BridgeGate.requestCookieHeader(DirectTargetTest.bridge(), null, DirectTargetTest.BRIDGE_URL)
        );
    }

    @Test
    public void stoppingExpiresTheGateAndForgettingExpiresTheSessionToo() {
        RecordingJar jar = new RecordingJar();
        assertTrue(BridgeGate.clearGate(DirectTargetTest.bridge(), jar));
        assertEquals(1, jar.headers.size());
        assertEquals("_neha_bridge_gate=; Path=/; Max-Age=0", jar.headers.get(0));
        assertEquals(DirectTargetTest.BRIDGE_URL, jar.urls.get(0));

        RecordingJar forgotten = new RecordingJar();
        assertTrue(BridgeGate.clearAll(DirectTargetTest.bridge(), DirectTargetTest.record(), forgotten));
        assertEquals(2, forgotten.headers.size());
        assertEquals("_neha_bridge_gate=; Path=/; Max-Age=0", forgotten.headers.get(0));
        assertEquals("neha_host=; Path=/; Max-Age=0", forgotten.headers.get(1));
        assertTrue(BridgeGate.clearAll(DirectTargetTest.bridge(), null, forgotten));
        assertEquals(3, forgotten.headers.size());
    }
    @Test
    public void hostPrefixedSessionCookiesCarrySecureAndClearWithSecure() {
        RecordingJar jar = new RecordingJar();
        DirectRecord record = new DirectRecord(
            DirectTargetTest.TOKEN,
            "__Host-neha_host",
            DirectTargetTest.target()
        );
        assertTrue(BridgeGate.install(DirectTargetTest.bridge(), record, jar));
        assertEquals(2, jar.headers.size());
        assertEquals(
            "_neha_bridge_gate=" + SECRET + "; Path=/; HttpOnly; SameSite=Strict",
            jar.headers.get(0)
        );
        assertEquals(
            "__Host-neha_host=" + DirectTargetTest.TOKEN
                + "; Path=/; HttpOnly; SameSite=Strict; Secure; Max-Age=34560000",
            jar.headers.get(1)
        );

        RecordingJar cleared = new RecordingJar();
        assertTrue(BridgeGate.clearAll(DirectTargetTest.bridge(), record, cleared));
        assertEquals("_neha_bridge_gate=; Path=/; Max-Age=0", cleared.headers.get(0));
        assertEquals(
            "__Host-neha_host=; Path=/; Max-Age=0; Secure",
            cleared.headers.get(1)
        );
    }

    @Test
    public void forgettingClearsTheSessionEvenAfterTheBridgeStopped() {
        RecordingJar jar = new RecordingJar();
        assertTrue(BridgeGate.clearSessionForPeer(
            DirectTargetTest.PEER_ORIGIN,
            DirectTargetTest.record(),
            jar
        ));
        assertEquals(1, jar.urls.size());
        assertEquals("http://neha-peer-27loajpwfzhrnydt.localhost/", jar.urls.get(0));
        assertEquals("neha_host=; Path=/; Max-Age=0", jar.headers.get(0));

        RecordingJar host = new RecordingJar();
        DirectRecord prefixed = new DirectRecord(
            DirectTargetTest.TOKEN,
            "__Host-neha_host",
            DirectTargetTest.target()
        );
        assertTrue(BridgeGate.clearSessionForPeer(DirectTargetTest.PEER_ORIGIN, prefixed, host));
        assertEquals("__Host-neha_host=; Path=/; Max-Age=0; Secure", host.headers.get(0));

        RecordingJar refused = new RecordingJar();
        assertFalse(BridgeGate.clearSessionForPeer("https://evil.example", prefixed, refused));
        assertTrue(refused.urls.isEmpty());
    }

}
