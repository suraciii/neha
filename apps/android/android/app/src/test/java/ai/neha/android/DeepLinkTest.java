package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class DeepLinkTest {

    private static final String VALID_CODE = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmno-_";

    @Test
    public void parsesJoinLink() {
        DeepLink link = DeepLink.parseUri(
            "neha://join?code=" + VALID_CODE + "&origin=https%3A%2F%2Fneha.example.com"
        );
        assertNotNull(link);
        assertEquals(DeepLink.Kind.JOIN, link.kind());
        assertEquals(VALID_CODE, link.code());
        assertEquals("https://neha.example.com", link.origin());
        assertNull(link.url());

        // Loopback HTTP origin is accepted for local development.
        DeepLink loopback = DeepLink.parseUri(
            "neha://join?code=" + VALID_CODE + "&origin=http%3A%2F%2F127.0.0.1%3A7612"
        );
        assertNotNull(loopback);
        assertEquals("http://127.0.0.1:7612", loopback.origin());
    }

    @Test
    public void rejectsMalformedOrUnsafeJoinLinks() {
        // Wrong code length or invalid chars.
        assertNull(DeepLink.parseUri("neha://join?code=short&origin=https%3A%2F%2Fneha.example.com"));
        assertNull(DeepLink.parseUri("neha://join?code=" + VALID_CODE + "X&origin=https%3A%2F%2Fneha.example.com"));
        // Non-HTTPS remote origin.
        assertNull(DeepLink.parseUri("neha://join?code=" + VALID_CODE + "&origin=http%3A%2F%2Fneha.example.com"));
        // Origin carrying path, query, fragment, or credentials.
        assertNull(DeepLink.parseUri("neha://join?code=" + VALID_CODE + "&origin=https%3A%2F%2Fneha.example.com%2Fextra"));
        assertNull(DeepLink.parseUri("neha://join?code=" + VALID_CODE + "&origin=https%3A%2F%2Fuser%3Apass%40neha.example.com"));
        // Extra unknown param or duplicate param or fragment.
        assertNull(DeepLink.parseUri("neha://join?code=" + VALID_CODE + "&origin=https%3A%2F%2Fneha.example.com&extra=1"));
        assertNull(DeepLink.parseUri("neha://join?code=" + VALID_CODE + "&origin=https%3A%2F%2Fneha.example.com#frag"));
    }

    @Test
    public void parsesOpenLinkAndRejectsUnsafeTargets() {
        DeepLink open = DeepLink.parseUri(
            "neha://open?url=https%3A%2F%2Fteam.example.com%2Fspace-invite%23tok123456789012345"
        );
        assertNotNull(open);
        assertEquals(DeepLink.Kind.OPEN, open.kind());
        assertEquals("https://team.example.com", open.origin());
        assertEquals("https://team.example.com/space-invite#tok123456789012345", open.url());

        // Loopback HTTP works for local dev.
        DeepLink local = DeepLink.parseUri("neha://open?url=http%3A%2F%2Flocalhost%3A7612%2Fchats%2F1");
        assertNotNull(local);
        assertEquals("http://localhost:7612", local.origin());
        assertEquals("http://localhost:7612/chats/1", local.url());

        // Reject /__auth handoff path.
        assertNull(DeepLink.parseUri("neha://open?url=https%3A%2F%2Fteam.example.com%2F__auth%3Fcode%3Dabc"));
        // Reject non-HTTPS remote URL.
        assertNull(DeepLink.parseUri("neha://open?url=http%3A%2F%2Fteam.example.com%2F"));
        // Reject credentials in URL.
        assertNull(DeepLink.parseUri("neha://open?url=https%3A%2F%2Fuser%3Apass%40team.example.com%2F"));
        // Reject dangerous schemes.
        assertNull(DeepLink.parseUri("neha://open?url=javascript%3Aalert(1)"));
        assertNull(DeepLink.parseUri("neha://open?url=file%3A%2F%2F%2Fetc%2Fpasswd"));
        assertNull(DeepLink.parseUri("neha://open?url=data%3Atext%2Fhtml%2C%3Cscript%3E"));
        assertNull(DeepLink.parseUri("neha://open?url=content%3A%2F%2Fcom.android.contacts"));
        assertNull(DeepLink.parseUri("neha://open?url=intent%3A%2F%2Fscan%2F%23Intent%3Bend"));
    }

    @Test
    public void parsesAuthDoneAndRejectsUiAndOversizedUris() {
        DeepLink done = DeepLink.parseUri("neha://auth-done");
        assertNotNull(done);
        assertEquals(DeepLink.Kind.AUTH_DONE, done.kind());
        assertNull(done.origin());
        assertNull(done.url());
        assertNull(done.code());

        // auth-done must carry zero arguments or secrets.
        assertNull(DeepLink.parseUri("neha://auth-done?token=secret"));
        assertNull(DeepLink.parseUri("neha://auth-done#secret"));
        assertNull(DeepLink.parseUri("neha://auth-done/extra"));

        // Reject neha://ui/... and unknown hosts/schemes.
        assertNull(DeepLink.parseUri("neha://ui/index.html"));
        assertNull(DeepLink.parseUri("neha://ui"));
        assertNull(DeepLink.parseUri("neha://unknown"));
        assertNull(DeepLink.parseUri("https://space.example.com"));
        assertNull(DeepLink.parseUri("javascript:alert(1)"));

        // Reject > 2048 chars.
        StringBuilder oversized = new StringBuilder("neha://open?url=https%3A%2F%2Fspace.example.com%2F");
        for (int i = 0; i < 2050; i++) oversized.append('a');
        assertNull(DeepLink.parseUri(oversized.toString()));
    }

    @Test
    public void extractsFirstValidHttpsUrlFromSharedText() {
        DeepLink fromWeChat = DeepLink.parseSharedText(
            "Join our team Space: https://team.example.com/space-invite#abc1234567890123456!"
        );
        assertNotNull(fromWeChat);
        assertEquals(DeepLink.Kind.OPEN, fromWeChat.kind());
        assertEquals("https://team.example.com", fromWeChat.origin());
        assertEquals("https://team.example.com/space-invite#abc1234567890123456", fromWeChat.url());

        // Rejects shared text with no HTTPS URL, credentials, or /__auth.
        assertNull(DeepLink.parseSharedText("Check out http://insecure.example.com/invite"));
        assertNull(DeepLink.parseSharedText("https://user:pass@team.example.com/"));
        assertNull(DeepLink.parseSharedText("https://team.example.com/__auth?code=123"));
        assertNull(DeepLink.parseSharedText("no links here"));
        assertNull(DeepLink.parseSharedText(null));
    }

    @Test
    public void validatesRedeemPayloadAndResponse() {
        assertEquals(
            "{\"code\":\"" + VALID_CODE + "\"}",
            DeepLink.buildRedeemRequestBody(VALID_CODE)
        );
        // Same-origin response is accepted.
        assertEquals(
            "https://neha.example.com/",
            DeepLink.parseRedeemResponseUrl(
                "https://neha.example.com",
                "{\"url\":\"https://neha.example.com\"}"
            )
        );
        // Direct subdomain of the confirmed deployment origin is accepted.
        assertEquals(
            "https://team.neha.example.com/",
            DeepLink.parseRedeemResponseUrl(
                "https://neha.example.com",
                "{\"url\":\"https://team.neha.example.com\"}"
            )
        );
        // Cross-origin, nested subdomain, loopback, /__auth, insecure, and bad schemes are rejected.
        assertNull(
            DeepLink.parseRedeemResponseUrl(
                "https://neha.example.com",
                "{\"url\":\"https://evil.example.com/\"}"
            )
        );
        assertNull(
            DeepLink.parseRedeemResponseUrl(
                "https://neha.example.com",
                "{\"url\":\"https://a.b.neha.example.com/\"}"
            )
        );
        assertNull(
            DeepLink.parseRedeemResponseUrl(
                "https://neha.example.com",
                "{\"url\":\"http://127.0.0.1:7612/\"}"
            )
        );
        assertNull(
            DeepLink.parseRedeemResponseUrl(
                "https://neha.example.com",
                "{\"url\":\"https://team.neha.example.com/__auth?code=1\"}"
            )
        );
        assertNull(
            DeepLink.parseRedeemResponseUrl(
                "https://neha.example.com",
                "{\"url\":\"http://neha.example.com/\"}"
            )
        );
        assertNull(
            DeepLink.parseRedeemResponseUrl(
                "https://neha.example.com",
                "{\"url\":\"javascript:alert(1)\"}"
            )
        );
        assertNull(DeepLink.parseRedeemResponseUrl("https://neha.example.com", "not-json"));
        assertNull(DeepLink.parseRedeemResponseUrl(null, "{\"url\":\"https://neha.example.com/\"}"));
    }

    @Test
    public void directCodesArriveFromOpenLinksAndSharedText() {
        String code = ConnectCodeTest.code(0);
        String mixed = "https://pc.ts.net/connect?pair=abc#p2p=" + code;

        // neha://open with a mixed link pairs directly and names the web host.
        DeepLink opened = DeepLink.parseUri("neha://open?url=" + mixed.replace("#", "%23"));
        assertNotNull(opened);
        assertEquals(DeepLink.Kind.DIRECT, opened.kind());
        assertEquals(code, opened.code());
        assertEquals("https://pc.ts.net", opened.origin());
        assertEquals(mixed, opened.url());

        // Shared text that is the code itself pairs too, with no web host.
        DeepLink shared = DeepLink.parseSharedText("  " + code + "\n");
        assertNotNull(shared);
        assertEquals(DeepLink.Kind.DIRECT, shared.kind());
        assertEquals(code, shared.code());
        assertNull(shared.origin());
        assertNull(shared.url());

        // A mixed link pasted into another app still carries its code.
        DeepLink sharedMixed = DeepLink.parseSharedText("Scan this: " + mixed);
        assertNotNull(sharedMixed);
        assertEquals(DeepLink.Kind.DIRECT, sharedMixed.kind());
        assertEquals(code, sharedMixed.code());
        assertEquals("https://pc.ts.net", sharedMixed.origin());

        // An ordinary https address is untouched by the direct rules.
        DeepLink web = DeepLink.parseUri(
            "neha://open?url=" + "https://pc.ts.net/connect?pair=abc".replace(":", "%3A").replace("/", "%2F")
        );
        assertNotNull(web);
        assertEquals(DeepLink.Kind.OPEN, web.kind());
        assertEquals("https://pc.ts.net/connect?pair=abc", web.url());
    }

    @Test
    public void mixedLinksWithoutAUsableCodeAreRefusedNotOpenedAsAPage() {
        assertNull(DeepLink.parseUri(
            "neha://open?url=" + "https://pc.ts.net/connect#p2p=neha-connect%2F2%3AABCDE".replace("#", "%23")
        ));
        assertNull(DeepLink.parseSharedText("https://pc.ts.net/connect#p2p=garbage"));
        assertNull(DeepLink.parseUri(
            "neha://open?url=" + "https://pc.ts.net/__auth?code=1#p2p=neha-connect%2F1%3AABCDE".replace("#", "%23")
        ));
        // A computer-pairing code still parses; the shell refuses it natively with its own words.
        DeepLink computer = DeepLink.parseUri(
            "neha://open?url=" + ("https://pc.ts.net/connect#p2p=" + ConnectCodeTest.code(1)).replace("#", "%23")
        );
        assertNotNull(computer);
        assertEquals(DeepLink.Kind.DIRECT, computer.kind());
        assertTrue(ConnectCode.isComputerPair(computer.code()));
    }
}
