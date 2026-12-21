package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;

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
}
