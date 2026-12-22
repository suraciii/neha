package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.util.Arrays;
import java.util.Base64;
import java.util.List;
import java.util.Map;
import org.junit.Test;

public final class DirectTargetTest {

    /** The public key of Ed25519 seed [7; 32]; the Space derives its slug from it. */
    private static final String GOLDEN_ENDPOINT = "6kpsY-KcUgq-9VB7Ey7F-ZVHdq6-vnuSQh7qaRRG0iw";
    private static final String GATE = "_neha_bridge_gate=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopq";
    static final String BRIDGE_URL = "http://neha-peer-27loajpwfzhrnydt.localhost:54321";
    static final String PEER_ORIGIN = "https://27loajpwfzhrnydt.p2p.neha.invalid";
    static final String TOKEN = "s3ssion_token-Value_0123456789";

    static DirectTarget target() {
        return DirectTarget.fromJson(
            "{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\",\"hints\":[\"192.168.1.20:443\",\"[fe80::1]:443\"],"
                + "\"relay_url\":\"https://relay.example.net/\",\"ca_sha256\":"
                + "\"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\","
                + "\"qad_port\":443,\"relay_token\":\"relay-secret-123\",\"cookie_name\":\"neha_host\","
                + "\"space_id\":\"spc_123\",\"space_address\":\"https://home.example.com\",\"space_name\":\"Home\"}"
        );
    }

    static DirectRecord record() {
        return new DirectRecord(TOKEN, "neha_host", target());
    }

    static BridgeInfo bridge() {
        return BridgeInfo.of(BRIDGE_URL, GATE, PEER_ORIGIN);
    }

    @Test
    public void slugMatchesThePublishedGoldenValue() {
        DirectTarget target = target();
        assertEquals("27loajpwfzhrnydt", target.slug());
        assertEquals(PEER_ORIGIN, target.peerOrigin());
        assertEquals(16, target.slug().length());
        DirectTarget other = DirectTarget.fromJson(
            "{\"endpoint_id\":\"" + Base64.getUrlEncoder().withoutPadding().encodeToString(new byte[32]) + "\"}"
        );
        assertFalse(other.slug().equals(target.slug()));
    }

    @Test
    public void targetReadsEveryFieldAndRoundTrips() {
        DirectTarget target = target();
        assertEquals(GOLDEN_ENDPOINT, target.endpointId());
        assertEquals(Arrays.asList("192.168.1.20:443", "[fe80::1]:443"), target.hints());
        assertEquals("https://relay.example.net/", target.relayUrl());
        assertEquals("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", target.caSha256());
        assertEquals(Long.valueOf(443), target.qadPort());
        assertEquals("relay-secret-123", target.relayToken());
        assertEquals("neha_host", target.cookieName());
        assertEquals("spc_123", target.spaceId());
        assertEquals("https://home.example.com", target.spaceAddress());
        assertEquals("Home", target.spaceName());
        // toJson is the target_json start_bridge takes, so it round-trips.
        DirectTarget again = DirectTarget.fromJson(target.toJson());
        assertEquals(target.toJson(), again.toJson());
        assertTrue(target.toJson().startsWith("{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\""));
        assertFalse(target.toJson().contains("\"space_pk\""));
        // The relay token never reaches a textual description.
        assertFalse(target.toString().contains("relay-secret-123"));
        assertTrue(target.toString().contains("<redacted>"));
    }

    @Test
    public void pureLanTargetOmitsAbsentFields() {
        DirectTarget lan = DirectTarget.fromJson("{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\",\"hints\":[]}");
        assertNull(lan.relayUrl());
        assertNull(lan.relayToken());
        assertNull(lan.cookieName());
        assertEquals("{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\",\"hints\":[]}", lan.toJson());
    }

    @Test
    public void malformedTargetsAreRefused() {
        String prefix = "{\"endpoint_id\":\"";
        String shortKey = Base64.getUrlEncoder().withoutPadding().encodeToString(new byte[31]);
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson(prefix + shortKey + "\"}"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson(prefix + "not*base64*43_chars_long_enough_to_pass_regex_x\"}"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson("{\"hints\":[]}"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson(
            prefix + GOLDEN_ENDPOINT + "\",\"hints\":[\"192.168.1.20:443\",\"evil host:1\"]}"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson(
            prefix + GOLDEN_ENDPOINT + "\",\"relay_url\":\"http://relay.example.net/\"}"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson(
            prefix + GOLDEN_ENDPOINT + "\",\"ca_sha256\":\"abc\"}"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson(
            prefix + GOLDEN_ENDPOINT + "\",\"qad_port\":0}"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson(
            prefix + GOLDEN_ENDPOINT + "\",\"qad_port\":\"443\"}"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson(
            prefix + GOLDEN_ENDPOINT + "\",\"cookie_name\":\"neha host; Path=/\"}"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson(
            prefix + GOLDEN_ENDPOINT + "\",\"space_name\":\"bad\\u0007name\"}"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson("not json"));
        assertThrows(IllegalArgumentException.class, () -> DirectTarget.fromJson("[1,2]"));
    }

    @Test
    public void pairingAnswerBecomesARecord() {
        DirectPairing pairing = DirectPairing.parse(
            "{\"token\":\"" + TOKEN + "\",\"account\":{\"display_name\":\"Ada\"},\"direct\":"
                + target().toJson() + ",\"computer\":null}"
        );
        assertEquals("neha_host=" + TOKEN, pairing.record().sessionCookieHeader());
        assertEquals("Home", pairing.displayName());
        assertEquals(PEER_ORIGIN, pairing.record().peerOrigin());
        assertFalse(pairing.toString().contains(TOKEN));
        assertFalse(pairing.record().toString().contains(TOKEN));

        // The account's name stands in when the Space has none.
        DirectPairing unnamed = DirectPairing.parse(
            "{\"token\":\"" + TOKEN + "\",\"account\":{\"display_name\":\"Ada\"},\"direct\":"
                + "{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\",\"cookie_name\":\"neha_host\"}" + "}"
        );
        assertEquals("Ada", unnamed.displayName());

        DirectPairing blankSpace = DirectPairing.parse(
            "{\"token\":\"" + TOKEN + "\",\"account\":{\"display_name\":\" Ada \"},\"direct\":"
                + "{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\",\"cookie_name\":\"neha_host\","
                + "\"space_name\":\"  \"}" + "}"
        );
        assertEquals("Ada", blankSpace.displayName());
    }

    @Test
    public void pairingWithoutSignInCarriesNeitherTokenNorCookie() {
        DirectPairing open = DirectPairing.parse(
            "{\"token\":null,\"account\":null,\"direct\":{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\"}}"
        );
        assertNull(open.record().token());
        assertNull(open.record().sessionCookieHeader());
        assertNull(open.displayName());
        assertEquals("{\"token\":null,\"cookie_name\":null,\"target\":{\"endpoint_id\":\""
            + GOLDEN_ENDPOINT + "\",\"hints\":[]}}", open.record().toJson());
        DirectRecord again = DirectRecord.fromJson(open.record().toJson());
        assertEquals(open.record().toJson(), again.toJson());
    }

    @Test
    public void tokenAndCookieNameComeTogetherOrNotAtAll() {
        assertThrows(IllegalArgumentException.class, () -> DirectPairing.parse(
            "{\"token\":\"" + TOKEN + "\",\"direct\":{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\"}}"));
        assertThrows(IllegalArgumentException.class, () -> DirectPairing.parse(
            "{\"direct\":{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\",\"cookie_name\":\"neha_host\"}}"));
        assertThrows(IllegalArgumentException.class, () -> DirectPairing.parse(
            "{\"token\":123,\"direct\":{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\",\"cookie_name\":\"neha_host\"}}"));
        assertThrows(IllegalArgumentException.class, () -> DirectPairing.parse("{\"computer\":null}"));
        assertThrows(IllegalArgumentException.class, () -> DirectPairing.parse(
            "{\"computer\":{\"id\":\"pc\"},\"direct\":{\"endpoint_id\":\"" + GOLDEN_ENDPOINT + "\"}}"));
        assertThrows(IllegalArgumentException.class, () -> new DirectRecord(TOKEN, null, target()));
        assertThrows(IllegalArgumentException.class, () -> new DirectRecord("bad token; x", "neha_host", target()));
    }

    @Test
    public void jsonReaderKeepsShapesAndRefusesGarbage() {
        Map<String, Object> object = JsonValues.parseObject(
            "{\"a\":1,\"b\":2.5,\"c\":[true,null,\"x\"],\"d\":{\"e\":\"\\u0041\"},\"f\":9007199254740993}"
        );
        assertEquals(1L, object.get("a"));
        assertEquals(2.5, object.get("b"));
        assertEquals(Arrays.asList(true, null, "x"), object.get("c"));
        assertEquals("A", JsonValues.object(object, "d").get("e"));
        assertEquals(9007199254740993L, object.get("f"));
        assertEquals(Long.valueOf(9007199254740993L), JsonValues.integer(object, "f"));
        assertNull(JsonValues.integer(object, "b"));
        assertNull(JsonValues.string(object, "a"));
        assertThrows(IllegalArgumentException.class, () -> JsonValues.parseObject("{\"a\":1,}"));
        assertThrows(IllegalArgumentException.class, () -> JsonValues.parseObject("{\"a\":1} extra"));
        assertThrows(IllegalArgumentException.class, () -> JsonValues.parseObject("{\"a\":01}"));
        assertThrows(IllegalArgumentException.class, () -> JsonValues.parseObject("1e999"));
        StringBuilder deep = new StringBuilder();
        for (int index = 0; index < 20; index++) deep.append("{\"a\":");
        deep.append('1');
        for (int index = 0; index < 20; index++) deep.append('}');
        assertThrows(IllegalArgumentException.class, () -> JsonValues.parse(deep.toString()));
        assertThrows(IllegalArgumentException.class, () -> JsonValues.parseObject(null));
        StringBuilder quote = new StringBuilder();
        JsonValues.quote(quote, "a\"b\\c\n\u0001é");
        assertEquals("\"a\\\"b\\\\c\\n\\u0001é\"", quote.toString());
        assertNotNull(JsonValues.parse(quote.toString()));
    }
}
