package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.util.Base64;
import org.junit.Test;

public final class ConnectCodeTest {

    /** ver | flags | space_pk | token | expires_at | hints_count */
    static String code(int flags) {
        byte[] payload = new byte[75];
        payload[0] = 1;
        payload[1] = (byte) flags;
        for (int index = 0; index < 32; index++) payload[2 + index] = (byte) (index + 1);
        for (int index = 0; index < 32; index++) payload[34 + index] = (byte) (0xa0 + index);
        for (int index = 0; index < 8; index++) payload[66 + index] = 0x22;
        return ConnectCode.PREFIX + Base64.getUrlEncoder().withoutPadding().encodeToString(payload);
    }

    static String payload(String base64) {
        return ConnectCode.PREFIX + base64;
    }

    @Test
    public void bareCodeIsAcceptedVerbatim() {
        String code = code(0);
        assertEquals(code, ConnectCode.extract(code));
        assertEquals(code, ConnectCode.extract("  " + code + "\n"));
    }

    @Test
    public void mixedLinkYieldsTheFragmentCode() {
        String code = code(0);
        String encoded = code.replace("/", "%2F").replace(":", "%3A");
        assertEquals(code, ConnectCode.extract("https://pc.ts.net/connect?pair=abc#p2p=" + code));
        assertEquals(code, ConnectCode.extract("https://pc.ts.net/connect?pair=abc#p2p=" + encoded));
        assertEquals(code, ConnectCode.extract("https://pc.ts.net/connect#x=1&p2p=" + encoded + "&y=2"));
        // A loopback development link is a Space address too.
        assertEquals(code, ConnectCode.extract("http://127.0.0.1:7612/connect#p2p=" + code));
    }

    @Test
    public void computerCodesAreRecognized() {
        assertFalse(ConnectCode.isComputerPair(code(0)));
        assertTrue(ConnectCode.isComputerPair(code(1)));
        assertTrue(ConnectCode.isComputerPair(code(0x21)));
        assertFalse(ConnectCode.isComputerPair(null));
        assertFalse(ConnectCode.isComputerPair("neha-connect/1:not-a-code"));
    }

    @Test
    public void mixedLinkIsDetectedEvenWhenItsCodeIsUnusable() {
        assertTrue(ConnectCode.isMixedLink("https://pc.ts.net/connect#p2p=garbage"));
        assertTrue(ConnectCode.isMixedLink("https://pc.ts.net/connect#p2p="));
        assertFalse(ConnectCode.isMixedLink("https://pc.ts.net/connect?pair=abc"));
        assertFalse(ConnectCode.isMixedLink("https://pc.ts.net/invite#tok123456789012345"));
        assertFalse(ConnectCode.isMixedLink("neha-connect/1:garbage"));
    }

    @Test
    public void unusableCodesAndLinksAreRefused() {
        String good = code(0);
        assertNull(ConnectCode.extract("neha-connect/2:" + good.substring(ConnectCode.PREFIX.length())));
        assertNull(ConnectCode.extract(good + "="));
        assertNull(ConnectCode.extract(good + "+"));
        assertNull(ConnectCode.extract(payload("AQ")));
        assertNull(ConnectCode.extract(payload(Base64.getUrlEncoder().withoutPadding().encodeToString(new byte[74]))));
        // Version byte 2 under a /1: prefix.
        byte[] future = new byte[75];
        future[0] = 2;
        assertNull(ConnectCode.extract(payload(Base64.getUrlEncoder().withoutPadding().encodeToString(future))));
        // The link part of a mixed link must be a Space address.
        assertNull(ConnectCode.extract("http://pc.ts.net/connect#p2p=" + good));
        assertNull(ConnectCode.extract("https://user:pass@pc.ts.net/connect#p2p=" + good));
        assertNull(ConnectCode.extract("javascript:alert(1)#p2p=" + good));
        StringBuilder oversized = new StringBuilder(good);
        while (oversized.length() <= ConnectCode.MAX_INPUT_LENGTH) oversized.append('A');
        assertNull(ConnectCode.extract(oversized.toString()));
        assertNull(ConnectCode.extract(null));
        assertNull(ConnectCode.extract("   "));
    }

    @Test
    public void ordinaryAddressesCarryNoCode() {
        assertNull(ConnectCode.extract("https://space.example.com"));
        assertNull(ConnectCode.extract("https://space.example.com/invite?lang=zh#s3cret"));
        assertNull(ConnectCode.extract("https://pc.ts.net/connect?pair=abc"));
        assertNull(ConnectCode.extract("http://127.0.0.1:7612"));
        assertNull(ConnectCode.extract("not an address"));
    }
}
