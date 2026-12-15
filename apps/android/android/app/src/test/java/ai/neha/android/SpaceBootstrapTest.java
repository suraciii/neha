package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class SpaceBootstrapTest {

    @Test
    public void parseAcceptsSingleOriginAndToleratesExtraFields() {
        SpaceBootstrap bootstrap = SpaceBootstrap.parse(
            "https://solo.example.com",
            "{\"address_mode\":\"single_origin\",\"ux_mode\":\"single\"," +
                "\"deployment_mode\":\"standalone\",\"initialized\":true," +
                "\"quota\":5,\"account\":{\"id\":\"u1\",\"roles\":[\"owner\",null,false]}}"
        );
        assertNotNull(bootstrap);
        assertEquals("single_origin", bootstrap.addressMode());
        assertNull(bootstrap.rootOrigin());
        assertTrue(bootstrap.isSingleOrigin());
        assertFalse(bootstrap.isSubdomain());

        SpaceBootstrap fromHostConfig = SpaceBootstrap.parse(
            "https://solo.example.com",
            "{\"address_mode\":\"single_origin\",\"root_origin\":\"https://solo.example.com\"}"
        );
        assertNotNull(fromHostConfig);
        assertTrue(fromHostConfig.isSingleOrigin());
        assertNull(fromHostConfig.rootOrigin());
    }

    @Test
    public void parseAcceptsValidSubdomainAndNormalizesRoot() {
        SpaceBootstrap bootstrap = SpaceBootstrap.parse(
            "https://acme.example.com",
            "{\"address_mode\":\"subdomain\",\"root_origin\":\"HTTPS://EXAMPLE.COM:443/\"," +
                "\"ux_mode\":\"multi\"}"
        );
        assertNotNull(bootstrap);
        assertEquals("subdomain", bootstrap.addressMode());
        assertEquals("https://example.com", bootstrap.rootOrigin());
        assertTrue(bootstrap.isSubdomain());
        assertFalse(bootstrap.isSingleOrigin());

        SpaceBootstrap nestedDomain = SpaceBootstrap.parse(
            "https://acme.app.example.com:8443",
            "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://app.example.com:8443\"}"
        );
        assertNotNull(nestedDomain);
        assertEquals("https://app.example.com:8443", nestedDomain.rootOrigin());

        SpaceBootstrap loopback = SpaceBootstrap.parse(
            "http://acme.localhost:7612",
            "{\"address_mode\":\"subdomain\",\"root_origin\":\"http://localhost:7612\"}"
        );
        assertNotNull(loopback);
        assertEquals("http://localhost:7612", loopback.rootOrigin());
    }

    @Test
    public void parseFailsClosedOnSpoofedForeignRootOrMultiLabelSubdomain() {
        assertNull(
            SpaceBootstrap.parse(
                "https://acme.example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://evil.com\"}"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "https://a.b.example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://example.com\"}"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "https://example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://example.com\"}"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "https://evil-example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://example.com\"}"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "https://acme.example.com:8443",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://example.com\"}"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "http://acme.localhost:7612",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://localhost:7612\"}"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "https://acme.example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://example.com/login\"}"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "https://acme.example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://user:pass@example.com\"}"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "https://acme.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://com\"}"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "https://acme.127.0.0.1",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://127.0.0.1\"}"
            )
        );
    }

    @Test
    public void parseRejectsInvalidJsonAndInvalidModes() {
        assertNull(SpaceBootstrap.parse("https://acme.example.com", null));
        assertNull(SpaceBootstrap.parse("https://acme.example.com", ""));
        assertNull(SpaceBootstrap.parse("https://acme.example.com", "{not-json}"));
        assertNull(SpaceBootstrap.parse("https://acme.example.com", "{}"));
        assertNull(SpaceBootstrap.parse("https://acme.example.com", "{\"address_mode\":\"other\"}"));
        assertNull(SpaceBootstrap.parse("https://acme.example.com", "{\"address_mode\":null}"));
        assertNull(SpaceBootstrap.parse("https://acme.example.com", "{\"address_mode\":\"subdomain\"}"));
        assertNull(
            SpaceBootstrap.parse(
                "https://acme.example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":null}"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "https://acme.example.com",
                "{\"address_mode\":\"single_origin\"} trailing"
            )
        );
        assertNull(
            SpaceBootstrap.parse(
                "https://acme.example.com",
                "{\"address_mode\":\"single_origin\",\"address_mode\":\"single_origin\"}"
            )
        );
        assertNull(SpaceBootstrap.parse("http://acme.example.com", "{\"address_mode\":\"single_origin\"}"));
    }

    @Test
    public void canonicalRootLoginRequiresSameOriginLoginPathSingleSpaceAndNoFragmentOrCredentials() {
        String root = "https://example.com";
        assertTrue(SpaceBootstrap.isCanonicalRootLogin(root, "https://example.com/login?space=acme"));
        assertTrue(
            SpaceBootstrap.isCanonicalRootLogin(root, "https://EXAMPLE.COM:443/login?space=acme&failed=1")
        );

        assertFalse(SpaceBootstrap.isCanonicalRootLogin(root, "https://example.com/login"));
        assertFalse(SpaceBootstrap.isCanonicalRootLogin(root, "https://example.com/login?space="));
        assertFalse(SpaceBootstrap.isCanonicalRootLogin(root, "https://example.com/login?space=%20"));
        assertFalse(
            SpaceBootstrap.isCanonicalRootLogin(root, "https://example.com/login?space=a&space=b")
        );
        assertFalse(
            SpaceBootstrap.isCanonicalRootLogin(root, "https://example.com/login?space=acme#frag")
        );
        assertFalse(SpaceBootstrap.isCanonicalRootLogin(root, "https://example.com/login?space=acme#"));
        assertFalse(
            SpaceBootstrap.isCanonicalRootLogin(root, "https://user:pass@example.com/login?space=acme")
        );
        assertFalse(
            SpaceBootstrap.isCanonicalRootLogin(root, "https://acme.example.com/login?space=acme")
        );
        assertFalse(SpaceBootstrap.isCanonicalRootLogin(root, "https://evil.com/login?space=acme"));
        assertFalse(
            SpaceBootstrap.isCanonicalRootLogin(root, "https://example.com/your-spaces?space=acme")
        );
    }

    @Test
    public void rootOriginUrlAndSpaceToRootTargetsEnforceOriginAndPaths() {
        String root = "https://example.com";
        assertTrue(SpaceBootstrap.isRootOriginUrl(root, "https://example.com/your-spaces"));
        assertTrue(SpaceBootstrap.isRootOriginUrl(root, "https://example.com/account?tab=security"));
        assertFalse(SpaceBootstrap.isRootOriginUrl(root, "https://user:pass@example.com/account"));
        assertFalse(SpaceBootstrap.isRootOriginUrl(root, "https://acme.example.com/account"));
        assertFalse(SpaceBootstrap.isRootOriginUrl(root, "https://example.com:8443/account"));

        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/login?space=acme"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/console"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/console/"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/console.html"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/host.html"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/console/spaces"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/console/admin/accounts"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/admin"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/admin/accounts"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/your-spaces"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/account"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/space-invite#secret"));
        assertTrue(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/invite/#secret"));
        assertFalse(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/console-other"));
        assertFalse(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/administrator"));
        assertFalse(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/account-extra"));
        assertFalse(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/login"));
        assertFalse(SpaceBootstrap.isSpaceToRootTarget(root, "https://example.com/other"));
        assertFalse(SpaceBootstrap.isSpaceToRootTarget(root, "https://evil.com/account"));
    }

    @Test
    public void consolePathMatchesConsoleAndLegacyRoutesWithStrictSegments() {
        for (String path : new String[] {
            "/console",
            "/console/",
            "/console//",
            "/console/spaces",
            "/console/spaces/",
            "/console/admin/accounts",
            "/console.html",
            "/console.html/",
            "/host.html",
            "/host.html/",
            "/admin",
            "/admin/",
            "/admin/accounts",
            "/account",
            "/account/",
            "/your-spaces",
            "/your-spaces/",
        }) {
            assertTrue(SpaceBootstrap.isConsolePath(path));
        }
        for (String path : new String[] {
            "",
            "/",
            "/chat",
            "/settings",
            "/settings/general",
            "/console-other",
            "/administrator",
            "/account-extra",
            "/your-spaces-extra",
            "/your-spaces/one",
            "/console.html/extra",
            "/space-invite",
            "/invite",
            "/device",
            "/login",
            "console",
        }) {
            assertFalse(SpaceBootstrap.isConsolePath(path));
        }
        assertFalse(SpaceBootstrap.isConsolePath(null));
    }

    @Test
    public void spaceConsolePageRequiresASingleOriginSpaceOnItsOwnOrigin() {
        SpaceBootstrap single = SpaceBootstrap.parse(
            "https://solo.example.com",
            "{\"address_mode\":\"single_origin\"}"
        );
        SpaceBootstrap subdomain = SpaceBootstrap.parse(
            "https://acme.example.com",
            "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://example.com\"}"
        );
        assertNotNull(single);
        assertNotNull(subdomain);

        assertTrue(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://solo.example.com/console/admin"
            )
        );
        assertTrue(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://solo.example.com/console/spaces/"
            )
        );
        assertTrue(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://solo.example.com/console/account?tab=security#sessions"
            )
        );
        assertTrue(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://solo.example.com/admin/accounts"
            )
        );
        assertTrue(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://solo.example.com/account"
            )
        );
        assertTrue(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://solo.example.com/your-spaces"
            )
        );
        assertFalse(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://solo.example.com/console-other"
            )
        );
        assertFalse(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://solo.example.com/"
            )
        );
        assertFalse(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://evil.com/console/account"
            )
        );
        assertFalse(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://solo.example.com:8443/console/account"
            )
        );
        assertFalse(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                single,
                "https://user:pass@solo.example.com/console/account"
            )
        );
        assertFalse(
            SpaceBootstrap.isConsolePage(
                "https://acme.example.com",
                subdomain,
                "https://acme.example.com/console/account"
            )
        );
        assertFalse(
            SpaceBootstrap.isConsolePage(
                "https://acme.example.com",
                subdomain,
                "https://example.com/console/account"
            )
        );
        assertFalse(
            SpaceBootstrap.isConsolePage(
                null,
                null,
                "https://solo.example.com/console/account"
            )
        );
        assertTrue(
            SpaceBootstrap.isConsolePage(
                "http://localhost:7612",
                SpaceBootstrap.parse(
                    "http://localhost:7612",
                    "{\"address_mode\":\"single_origin\"}"
                ),
                "http://localhost:7612/console/account"
            )
        );

        // An offline or pre-existing saved Space may not have its bootstrap
        // yet; the Console may be what it is showing, so origin and path decide.
        assertTrue(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                null,
                "https://solo.example.com/console/account"
            )
        );
        assertFalse(
            SpaceBootstrap.isConsolePage(
                "https://solo.example.com",
                null,
                "https://evil.com/console/account"
            )
        );
    }

    @Test
    public void parseSpaceHandoffValidatesDirectSubdomainPathSingleCodeAndSeparatesOrigin() {
        String root = "https://example.com";
        SpaceBootstrap.Handoff handoff = SpaceBootstrap.parseSpaceHandoff(
            root,
            "https://ACME.Example.COM:443/__auth?code=one-time-secret"
        );
        assertNotNull(handoff);
        assertEquals("https://acme.example.com", handoff.origin());
        assertEquals("https://acme.example.com/__auth?code=one-time-secret", handoff.url());

        SpaceBootstrap.Handoff local = SpaceBootstrap.parseSpaceHandoff(
            "http://localhost:7612",
            "http://acme.localhost:7612/__auth?code=local-code"
        );
        assertNotNull(local);
        assertEquals("http://acme.localhost:7612", local.origin());
        assertEquals("http://acme.localhost:7612/__auth?code=local-code", local.url());

        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://example.com/__auth?code=abc"));
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://a.b.example.com/__auth?code=abc"));
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://acme.evil.com/__auth?code=abc"));
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://acme.example.com:8443/__auth?code=abc"));
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://acme.example.com/login?code=abc"));
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://acme.example.com/__auth"));
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://acme.example.com/__auth?code="));
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://acme.example.com/__auth?code=%20"));
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://acme.example.com/__auth?code=a&code=b"));
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://acme.example.com/__auth?code=abc#frag"));
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, "https://acme.example.com/__auth?code=abc#"));
        assertNull(
            SpaceBootstrap.parseSpaceHandoff(root, "https://user:pass@acme.example.com/__auth?code=abc")
        );
    }

    @Test
    public void parseSpaceHandoffAllowsOnlyTheSettingsDestination() {
        String root = "https://example.com";
        SpaceBootstrap.Handoff settings = SpaceBootstrap.parseSpaceHandoff(
            root,
            "https://acme.example.com/__auth?code=one-time-secret&to=settings"
        );
        assertNotNull(settings);
        assertEquals("https://acme.example.com", settings.origin());
        assertEquals(
            "https://acme.example.com/__auth?code=one-time-secret&to=settings",
            settings.url()
        );

        for (String invalid : new String[] {
            "https://acme.example.com/__auth?to=settings",
            "https://acme.example.com/__auth?code=abc&to=other",
            "https://acme.example.com/__auth?code=abc&to=",
            "https://acme.example.com/__auth?code=abc&to=SETTINGS",
            "https://acme.example.com/__auth?code=abc&to=settings&to=settings",
            "https://acme.example.com/__auth?code=abc&state=x",
            "https://acme.example.com/__auth?code=abc&to=settings&state=x",
            "https://acme.example.com/__auth?code=abc&&to=settings",
            "https://acme.example.com/__auth?code=abc&to=settings#fragment",
        }) {
            assertNull(SpaceBootstrap.parseSpaceHandoff(root, invalid));
        }
    }

    @Test
    public void hostAndSpaceCookieHelpersFilterAndExpireAccurately() {
        assertTrue(SpaceBootstrap.isHostCookieName("neha_host"));
        assertTrue(SpaceBootstrap.isHostCookieName("__Host-neha_host"));
        assertFalse(SpaceBootstrap.isHostCookieName("neha_host_extra"));
        assertFalse(SpaceBootstrap.isHostCookieName("neha_space_1"));
        assertFalse(SpaceBootstrap.isHostCookieName(null));

        assertTrue(SpaceBootstrap.isSpaceCookieName("neha_session_1"));
        assertTrue(SpaceBootstrap.isSpaceCookieName("neha_space_1"));
        assertTrue(SpaceBootstrap.isSpaceCookieName("__Host-neha_space_1"));
        assertFalse(SpaceBootstrap.isSpaceCookieName("neha_host"));
        assertFalse(SpaceBootstrap.isSpaceCookieName("__Host-neha_host"));

        String header =
            "theme=dark; __Host-neha_host=tok==; neha_host=; __Host-neha_space_s1=space-tok";
        assertEquals("__Host-neha_host=tok==", SpaceBootstrap.hostCookies(header));
        assertEquals("__Host-neha_space_s1=space-tok", SpaceBootstrap.spaceCookies(header));
        assertNull(SpaceBootstrap.hostCookies("theme=dark; neha_space_1=abc"));
        assertNull(SpaceBootstrap.spaceCookies("theme=dark; neha_host=abc"));

        assertEquals(
            "__Host-neha_host=; Max-Age=0; Path=/; Secure",
            SpaceBootstrap.expireCookieHeader("https://solo.example.com", "__Host-neha_host")
        );
        assertEquals(
            "neha_host=; Max-Age=0; Path=/; Secure",
            SpaceBootstrap.expireCookieHeader("https://solo.example.com", "neha_host")
        );
        assertEquals(
            "neha_host=; Max-Age=0; Path=/",
            SpaceBootstrap.expireCookieHeader("http://localhost:7612", "neha_host")
        );
        assertEquals(
            "__Host-neha_host=; Max-Age=0; Path=/; Secure",
            SpaceBootstrap.expireCookieHeader("http://localhost:7612", "__Host-neha_host")
        );
    }
}
