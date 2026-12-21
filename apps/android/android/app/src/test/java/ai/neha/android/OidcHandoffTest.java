package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import org.junit.Test;

public final class OidcHandoffTest {

    @Test
    public void extractsSameOriginOAuthStartProviderOnly() {
        assertEquals(
            "google",
            OidcHandoff.extractOAuthStartProvider(
                "https://neha.example.com",
                "https://neha.example.com/api/host/oauth/google/start"
            )
        );
        assertEquals(
            "corp-oidc_1",
            OidcHandoff.extractOAuthStartProvider(
                "https://neha.example.com",
                "https://neha.example.com/api/host/oauth/corp-oidc_1/start?return_to=%2F"
            )
        );
        // Must NOT intercept account linking, callbacks, MCP sign-in, or other origins.
        assertNull(
            OidcHandoff.extractOAuthStartProvider(
                "https://neha.example.com",
                "https://neha.example.com/api/host/oauth/google/link"
            )
        );
        assertNull(
            OidcHandoff.extractOAuthStartProvider(
                "https://neha.example.com",
                "https://neha.example.com/api/host/oauth/google/callback?code=123"
            )
        );
        assertNull(
            OidcHandoff.extractOAuthStartProvider(
                "https://neha.example.com",
                "https://neha.example.com/api/mcp/signin/abc/bind"
            )
        );
        assertNull(
            OidcHandoff.extractOAuthStartProvider(
                "https://neha.example.com",
                "https://evil.example.com/api/host/oauth/google/start"
            )
        );
        assertNull(
            OidcHandoff.extractOAuthStartProvider(
                "https://neha.example.com",
                "https://neha.example.com/api/host/oauth/../admin/start"
            )
        );
    }

    @Test
    public void extractsSpaceInviteTokenAndBuildsBrowserUrls() {
        String token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_12345";
        assertEquals(
            token,
            OidcHandoff.extractSpaceInviteToken("https://neha.example.com/space-invite#" + token)
        );
        assertNull(OidcHandoff.extractSpaceInviteToken("https://neha.example.com/space-invite"));
        assertNull(OidcHandoff.extractSpaceInviteToken("https://neha.example.com/other#" + token));
        assertNull(OidcHandoff.extractSpaceInviteToken("https://neha.example.com/space-invite#short"));

        assertEquals("ABCD-EFGH", OidcHandoff.formatDeviceCode("abcdefgh"));
        assertEquals("ABCD-EFGH", OidcHandoff.formatDeviceCode("abcd-efgh"));

        assertEquals(
            "https://neha.example.com/api/host/oauth/google/start?return_to=%2Fdevice%3Fcode%3DABCD-EFGH",
            OidcHandoff.buildOAuthBrowserUrl("https://neha.example.com", "google", "abcdefgh")
        );
        assertEquals(
            "https://neha.example.com/device?code=ABCD-EFGH#" + token,
            OidcHandoff.buildInviteBrowserUrl("https://neha.example.com", "abcdefgh", token)
        );

        assertEquals("{\"client_kind\":\"android\"}", OidcHandoff.buildStartRequestBody(null));
        assertEquals(
            "{\"client_kind\":\"android\",\"space_invite\":\"" + token + "\"}",
            OidcHandoff.buildStartRequestBody(token)
        );
    }

    @Test
    public void detectsExternalProvidersForUnauthenticatedInvites() {
        assertTrue(
            OidcHandoff.shouldUseCustomTabsForInvite(
                "{\"initialized\":true,\"account\":null,\"external_providers\":[{\"id\":\"google\",\"kind\":\"google\"}]}"
            )
        );
        // Signed-in users, uninitialized deployments, or deployments with no external providers keep in-app flow.
        assertFalse(
            OidcHandoff.shouldUseCustomTabsForInvite(
                "{\"initialized\":true,\"account\":{\"id\":\"1\"},\"external_providers\":[{\"id\":\"google\"}]}"
            )
        );
        assertFalse(
            OidcHandoff.shouldUseCustomTabsForInvite(
                "{\"initialized\":false,\"account\":null,\"external_providers\":[{\"id\":\"google\"}]}"
            )
        );
        assertFalse(
            OidcHandoff.shouldUseCustomTabsForInvite(
                "{\"initialized\":true,\"account\":null,\"external_providers\":[]}"
            )
        );
        assertFalse(OidcHandoff.shouldUseCustomTabsForInvite("invalid"));

        assertEquals(
            "subdomain",
            OidcHandoff.extractAddressModeFromConfig("{\"address_mode\":\"subdomain\",\"initialized\":true}")
        );
        assertEquals(
            "https://team.neha.example.com/",
            OidcHandoff.resolveInvitationTarget(
                "https://neha.example.com",
                "subdomain",
                "{\"space_address\":\"team\"}"
            )
        );
        assertEquals(
            "https://neha.example.com/",
            OidcHandoff.resolveInvitationTarget(
                "https://neha.example.com",
                "single_origin",
                "{\"space_address\":\"team\"}"
            )
        );
    }

    @Test
    public void parsesConnectStartPollAndCookies() {
        OidcHandoff.ConnectStart started = OidcHandoff.parseConnectStart(
            "{\"device\":\"dev1234567890123456789\",\"code\":\"abcdefgh\",\"expires_in\":900,\"interval\":2}"
        );
        assertNotNull(started);
        assertEquals("dev1234567890123456789", started.device());
        assertEquals("ABCD-EFGH", started.formattedCode());
        assertEquals(900, started.expiresInSecs());
        assertEquals(2000, started.intervalMs());

        // Clamps low interval to 500ms floor.
        OidcHandoff.ConnectStart fast = OidcHandoff.parseConnectStart(
            "{\"device\":\"dev1\",\"code\":\"abcdefgh\",\"expires_in\":5,\"interval\":0}"
        );
        assertNotNull(fast);
        assertTrue(fast.intervalMs() >= OidcHandoff.MIN_POLL_INTERVAL_MS);
        assertEquals(OidcHandoff.MIN_EXPIRES_IN_SECS, fast.expiresInSecs());

        // Rejects device with path traversal.
        assertNull(OidcHandoff.parseConnectStart("{\"device\":\"../evil\",\"code\":\"abcdefgh\"}"));

        assertEquals("pending", OidcHandoff.parsePollStatus("{\"status\":\"pending\",\"account\":null}"));
        assertEquals("approved", OidcHandoff.parsePollStatus("{\"status\":\"approved\",\"account\":{\"id\":\"1\"}}"));
        assertEquals("denied", OidcHandoff.parsePollStatus("{\"status\":\"denied\"}"));
        assertNull(OidcHandoff.parsePollStatus("{\"status\":\"unknown\"}"));

        List<String> startCookies = Arrays.asList(
            "other=1; Path=/",
            "__Secure-neha_connect=dev1.secretvalue; Path=/api/host/connect; HttpOnly; SameSite=Strict; Secure"
        );
        assertEquals("__Secure-neha_connect=dev1.secretvalue", OidcHandoff.extractConnectCookie(startCookies));
        assertNull(
            OidcHandoff.extractConnectCookie(
                Collections.singletonList("__Secure-neha_connect=; Path=/api/host/connect; Max-Age=0")
            )
        );

        List<String> pollCookies = Arrays.asList(
            "__Host-neha_host=sessiontoken123; Path=/; HttpOnly; Secure; SameSite=Lax",
            "__Secure-neha_connect=; Path=/api/host/connect; Max-Age=0; Secure",
            "unrelated=abc; Path=/"
        );
        List<String> hostCookies = OidcHandoff.extractHostSetCookies(pollCookies);
        assertEquals(1, hostCookies.size());
        assertTrue(hostCookies.get(0).startsWith("__Host-neha_host=sessiontoken123;"));
    }
}
