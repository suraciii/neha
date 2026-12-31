package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class SpaceNavigationPolicyTest {

    @Test
    public void backActionFollowsAuthRootLocalSpaceAndConsolePrecedence() {
        SpaceList spaces = new SpaceList();
        spaces.add("https://solo.example.com");
        spaces.setBootstrap(
            "https://solo.example.com",
            SpaceBootstrap.of("https://solo.example.com", SpaceBootstrap.MODE_SINGLE_ORIGIN, null)
        );

        // 1. Auth overlay wins over everything else.
        assertEquals(
            SpaceNavigationPolicy.BackAction.CLOSE_AUTH,
            SpaceNavigationPolicy.resolveBackAction(
                true, true, true, true, "https://localhost/error.html", "https://localhost", true, "https://solo.example.com/", spaces
            )
        );

        // 2. Root overlay steps back if history exists, else closes and returns.
        assertEquals(
            SpaceNavigationPolicy.BackAction.ROOT_GO_BACK,
            SpaceNavigationPolicy.resolveBackAction(
                false, true, true, false, null, "https://localhost", true, "https://solo.example.com/", spaces
            )
        );
        assertEquals(
            SpaceNavigationPolicy.BackAction.CLOSE_ROOT_AND_RETURN,
            SpaceNavigationPolicy.resolveBackAction(
                false, true, false, false, null, "https://localhost", true, "https://solo.example.com/", spaces
            )
        );

        // 3. Local error page returns to chooser; chooser delegates to JS back handler.
        assertEquals(
            SpaceNavigationPolicy.BackAction.SHOW_CHOOSER,
            SpaceNavigationPolicy.resolveBackAction(
                false, false, false, true, "https://localhost/error.html", "https://localhost", false, null, spaces
            )
        );
        assertEquals(
            SpaceNavigationPolicy.BackAction.EVALUATE_CHOOSER_BACK,
            SpaceNavigationPolicy.resolveBackAction(
                false, false, false, true, "https://localhost/index.html", "https://localhost", false, null, spaces
            )
        );

        // 4. Space Console page uses Console back probe; normal Space page uses root-state probe.
        assertEquals(
            SpaceNavigationPolicy.BackAction.EVALUATE_CONSOLE_BACK,
            SpaceNavigationPolicy.resolveBackAction(
                false, false, false, false, null, "https://localhost", true, "https://solo.example.com/console/account", spaces
            )
        );
        assertEquals(
            SpaceNavigationPolicy.BackAction.EVALUATE_SPACE_ROOT_STATE,
            SpaceNavigationPolicy.resolveBackAction(
                false, false, false, false, null, "https://localhost", true, "https://solo.example.com/chats/1", spaces
            )
        );
        assertEquals(
            SpaceNavigationPolicy.BackAction.FINISH,
            SpaceNavigationPolicy.resolveBackAction(
                false, false, false, false, null, "https://localhost", true, null, spaces
            )
        );
        assertEquals(
            SpaceNavigationPolicy.BackAction.FINISH,
            SpaceNavigationPolicy.resolveBackAction(
                false, false, false, false, null, "https://localhost", false, null, spaces
            )
        );
    }

    @Test
    public void consoleSpaceAndRootCloseResolutionsHandleAllFallbacks() {
        // Stale URL after async JS evaluation is ignored.
        assertEquals(
            SpaceNavigationPolicy.ConsoleBackAction.IGNORE,
            SpaceNavigationPolicy.resolveConsoleBackResult(
                "https://solo.example.com/console/account",
                "https://solo.example.com/",
                "true",
                true,
                "https://solo.example.com"
            )
        );
        assertEquals(
            SpaceNavigationPolicy.ConsoleBackAction.HISTORY_BACK,
            SpaceNavigationPolicy.resolveConsoleBackResult(
                "https://solo.example.com/console/account",
                "https://solo.example.com/console/account",
                "true",
                false,
                "https://solo.example.com"
            )
        );
        assertEquals(
            SpaceNavigationPolicy.ConsoleBackAction.WEBVIEW_GO_BACK,
            SpaceNavigationPolicy.resolveConsoleBackResult(
                "https://solo.example.com/console/account",
                "https://solo.example.com/console/account",
                "false",
                true,
                "https://solo.example.com"
            )
        );
        assertEquals(
            SpaceNavigationPolicy.ConsoleBackAction.LOAD_SPACE_ROOT,
            SpaceNavigationPolicy.resolveConsoleBackResult(
                "https://solo.example.com/console/account",
                "https://solo.example.com/console/account",
                "false",
                false,
                "https://solo.example.com"
            )
        );
        assertEquals(
            SpaceNavigationPolicy.ConsoleBackAction.SHOW_CHOOSER,
            SpaceNavigationPolicy.resolveConsoleBackResult(
                "https://solo.example.com/console/account",
                "https://solo.example.com/console/account",
                "false",
                false,
                null
            )
        );

        assertEquals(
            SpaceNavigationPolicy.SpaceRootBackAction.HISTORY_BACK,
            SpaceNavigationPolicy.resolveSpaceRootBackResult("false", "https://solo.example.com")
        );
        assertEquals(
            SpaceNavigationPolicy.SpaceRootBackAction.SHOW_CHOOSER,
            SpaceNavigationPolicy.resolveSpaceRootBackResult("true", "https://solo.example.com")
        );
        assertEquals(
            SpaceNavigationPolicy.SpaceRootBackAction.FINISH,
            SpaceNavigationPolicy.resolveSpaceRootBackResult("true", null)
        );

        assertEquals(
            SpaceNavigationPolicy.RootCloseTarget.RESTORE_SPACE,
            SpaceNavigationPolicy.resolveRootCloseTarget(true, true)
        );
        assertEquals(
            SpaceNavigationPolicy.RootCloseTarget.SHOW_CHOOSER,
            SpaceNavigationPolicy.resolveRootCloseTarget(false, true)
        );
        assertEquals(
            SpaceNavigationPolicy.RootCloseTarget.SHOW_CHOOSER,
            SpaceNavigationPolicy.resolveRootCloseTarget(true, false)
        );
    }

    @Test
    public void activeRootAndCustomDomainHandoffOwnershipPreventCrossDeploymentHijack() {
        SpaceList list = new SpaceList();
        list.add("https://team.neha.example.com");
        list.setBootstrap(
            "https://team.neha.example.com",
            SpaceBootstrap.of("https://team.neha.example.com", SpaceBootstrap.MODE_SUBDOMAIN, "https://neha.example.com")
        );
        assertEquals("https://neha.example.com", SpaceNavigationPolicy.activeRootOrigin(list));

        // Verified custom domain under neha.example.com resolves to its root.
        list.add("https://chat.custom.example");
        list.setBootstrap(
            "https://chat.custom.example",
            SpaceBootstrap.of("https://chat.custom.example", SpaceBootstrap.MODE_SUBDOMAIN, "https://neha.example.com", true)
        );
        assertEquals("https://neha.example.com", SpaceNavigationPolicy.activeRootOrigin(list));

        // SingleOrigin Space has no separate deployment root overlay.
        list.add("https://solo.example.com");
        list.setBootstrap(
            "https://solo.example.com",
            SpaceBootstrap.of("https://solo.example.com", SpaceBootstrap.MODE_SINGLE_ORIGIN, null)
        );
        assertNull(SpaceNavigationPolicy.activeRootOrigin(list));

        // Custom handoff to an origin already owned by neha.example.com is allowed for neha.example.com
        // but refused for a different deployment root.
        SpaceBootstrap.Handoff customHandoff = SpaceBootstrap.parseCustomHandoffCandidate(
            "https://neha.example.com",
            "https://chat.custom.example/__auth?code=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef"
        );
        assertTrue(
            SpaceNavigationPolicy.canAcceptCustomRootHandoff(list, "https://neha.example.com", customHandoff)
        );
        assertFalse(
            SpaceNavigationPolicy.canAcceptCustomRootHandoff(list, "https://other.example.com", customHandoff)
        );

        // Custom handoff targeting an already-saved direct Space is refused.
        String peer = "https://27loajpwfzhrnydt.p2p.neha.invalid";
        list.add(peer);
        list.setDirect(peer, "Home");
        SpaceBootstrap.Handoff directHijack = SpaceBootstrap.parseCustomHandoffCandidate(
            "https://neha.example.com",
            peer + "/__auth?code=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef"
        );
        assertNotNull(directHijack);
        assertFalse(
            SpaceNavigationPolicy.canAcceptCustomRootHandoff(list, "https://neha.example.com", directHijack)
        );

        // Attestation requires matching subdomain + customDomain + normalized root.
        SpaceBootstrap attested = SpaceBootstrap.of(
            "https://chat.custom.example",
            SpaceBootstrap.MODE_SUBDOMAIN,
            "https://neha.example.com",
            true
        );
        assertTrue(SpaceNavigationPolicy.isAttestedCustomDomain(attested, "https://neha.example.com"));
        assertFalse(SpaceNavigationPolicy.isAttestedCustomDomain(attested, "https://evil.example.com"));
        assertFalse(
            SpaceNavigationPolicy.isAttestedCustomDomain(
                SpaceBootstrap.of("https://solo.example.com", SpaceBootstrap.MODE_SINGLE_ORIGIN, null),
                "https://neha.example.com"
            )
        );
    }

    @Test
    public void spaceAddressesCanonicalRedirectsLocalPagesAndAuthHandoffSanitization() {
        SpaceList list = new SpaceList();
        list.add("http://127.0.0.1:7612");
        assertTrue(SpaceNavigationPolicy.isAllowedSpaceAddress(list, "http://127.0.0.1:7612/chats", false));
        assertTrue(
            SpaceNavigationPolicy.isAllowedSpaceAddress(list, "http://neha-abc123.localhost:7612/", false)
        );
        assertFalse(
            SpaceNavigationPolicy.isBlockedCanonicalRedirect(list, "http://neha-abc123.localhost:7612/")
        );

        // Saving the same canonical hostname on another port blocks the redirect.
        list.add("http://neha-abc123.localhost:7613");
        list.switchTo("http://127.0.0.1:7612");
        assertFalse(
            SpaceNavigationPolicy.isAllowedSpaceAddress(list, "http://neha-abc123.localhost:7612/", false)
        );
        assertTrue(
            SpaceNavigationPolicy.isBlockedCanonicalRedirect(list, "http://neha-abc123.localhost:7612/")
        );

        // Running bridge page is allowed for active Space.
        assertTrue(
            SpaceNavigationPolicy.isAllowedSpaceAddress(list, "http://127.0.0.1:44444/chats", true)
        );

        // Local page matching checks exact origin and path.
        assertTrue(
            SpaceNavigationPolicy.isLocalPage("https://localhost/error.html?x=1", "https://localhost", "/error.html")
        );
        assertFalse(
            SpaceNavigationPolicy.isLocalPage("https://evil.example/error.html", "https://localhost", "/error.html")
        );
        assertFalse(
            SpaceNavigationPolicy.isLocalPage("https://localhost/index.html", "https://localhost", "/error.html")
        );

        // One-time /__auth handoff URLs are never retained.
        assertEquals(
            "https://team.neha.example.com/",
            SpaceNavigationPolicy.sanitizeRetainedSpaceUrl(
                "https://team.neha.example.com/__auth?code=secret",
                "https://team.neha.example.com"
            )
        );
        assertEquals(
            "https://team.neha.example.com/chats/42",
            SpaceNavigationPolicy.sanitizeRetainedSpaceUrl(
                "https://team.neha.example.com/chats/42",
                "https://team.neha.example.com"
            )
        );
    }
}
