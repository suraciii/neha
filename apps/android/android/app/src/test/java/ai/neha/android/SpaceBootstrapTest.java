package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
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
    public void deploymentRootIsOnlyASubdomainAnswerNamingTheOriginAsItsOwnRoot() {
        // A Hosted Subdomain deployment root answers its Console config and
        // names itself as the root; that is the Account's entry point.
        assertEquals(
            "https://example.com",
            SpaceBootstrap.deploymentRoot(
                "https://example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://example.com\"," +
                    "\"console\":{\"default_section\":\"spaces\"},\"initialized\":true}"
            )
        );
        assertEquals(
            "http://localhost:7612",
            SpaceBootstrap.deploymentRoot(
                "http://localhost:7612/",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"http://localhost:7612\"}"
            )
        );
        // A Space subdomain beneath a root is never its own root.
        assertNull(
            SpaceBootstrap.deploymentRoot(
                "https://acme.example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://example.com\"}"
            )
        );
        // SingleOrigin shares its one Space, so that origin stays a Space.
        assertNull(
            SpaceBootstrap.deploymentRoot(
                "https://example.com",
                "{\"address_mode\":\"single_origin\",\"root_origin\":\"https://example.com\"}"
            )
        );
        // An uninitialized or unrelated answer proves nothing.
        assertNull(
            SpaceBootstrap.deploymentRoot(
                "https://example.com",
                "{\"initialized\":false,\"console\":{\"default_section\":\"spaces\"}}"
            )
        );
        assertNull(
            SpaceBootstrap.deploymentRoot("https://example.com", "{\"code\":\"not_found\"}")
        );
        assertNull(SpaceBootstrap.deploymentRoot("https://example.com", "{not-json}"));
        assertNull(
            SpaceBootstrap.deploymentRoot(
                "https://example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://example.com/console\"}"
            )
        );
        assertNull(
            SpaceBootstrap.deploymentRoot(
                "https://example.com",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://evil.test\"}"
            )
        );
        // A non-root address can never be promoted to a root.
        assertNull(
            SpaceBootstrap.deploymentRoot(
                "https://example.com/console",
                "{\"address_mode\":\"subdomain\",\"root_origin\":\"https://example.com\"}"
            )
        );
    }

    @Test
    public void mayNameDeploymentRootAllowsTheBareOriginAndRootEntryPagesOnly() {
        assertTrue(SpaceBootstrap.mayNameDeploymentRoot("https://example.com"));
        assertTrue(SpaceBootstrap.mayNameDeploymentRoot("https://example.com/"));
        assertTrue(SpaceBootstrap.mayNameDeploymentRoot("https://example.com/console/spaces"));
        assertTrue(SpaceBootstrap.mayNameDeploymentRoot("https://example.com/login?space=acme"));
        assertTrue(SpaceBootstrap.mayNameDeploymentRoot("https://example.com/register"));
        assertTrue(SpaceBootstrap.mayNameDeploymentRoot("https://example.com/register/"));
        assertTrue(SpaceBootstrap.mayNameDeploymentRoot("https://example.com/setup#token"));
        assertTrue(SpaceBootstrap.mayNameDeploymentRoot("https://example.com/device"));
        // An ordinary Space page or invitation link never waits on a root probe.
        assertFalse(SpaceBootstrap.mayNameDeploymentRoot("https://acme.example.com/chat/42"));
        assertFalse(SpaceBootstrap.mayNameDeploymentRoot("https://acme.example.com/register-other"));
        assertFalse(SpaceBootstrap.mayNameDeploymentRoot("https://acme.example.com/console-other"));
        assertFalse(SpaceBootstrap.mayNameDeploymentRoot("https://acme.example.com/administrator"));
        assertFalse(SpaceBootstrap.mayNameDeploymentRoot(null));
    }

    @Test
    public void resolveDeploymentRootPageRewritesBareRootToConsoleAndPreservesOtherRootPages() {
        String root = "https://example.com";
        assertEquals(
            "https://example.com/console",
            SpaceBootstrap.resolveDeploymentRootPage(root, "https://example.com")
        );
        assertEquals(
            "https://example.com/console",
            SpaceBootstrap.resolveDeploymentRootPage(root, "https://example.com/")
        );
        assertEquals(
            "https://example.com/?ref=link",
            SpaceBootstrap.resolveDeploymentRootPage(root, "https://example.com/?ref=link")
        );
        assertEquals(
            "https://example.com/#section",
            SpaceBootstrap.resolveDeploymentRootPage(root, "https://example.com/#section")
        );
        assertEquals(
            "https://example.com/register",
            SpaceBootstrap.resolveDeploymentRootPage(root, "https://example.com/register")
        );
        assertEquals(
            "https://example.com/console/spaces",
            SpaceBootstrap.resolveDeploymentRootPage(root, null)
        );
        assertEquals(
            "https://example.com/console/spaces",
            SpaceBootstrap.resolveDeploymentRootPage(root, "https://other.example.com/")
        );
        assertNull(SpaceBootstrap.resolveDeploymentRootPage("http://example.com", "http://example.com/"));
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

    @Test
    public void customSpaceDomainsRequireAttestationAndStayDisjointFromRootNamespace() {
        String root = "https://neha.corp.example";
        String custom = "https://team.corp.example";

        assertTrue(SpaceBootstrap.isCustomSpaceOrigin(custom, root));
        assertFalse(SpaceBootstrap.isCustomSpaceOrigin("https://team.neha.corp.example", root));
        assertFalse(SpaceBootstrap.isCustomSpaceOrigin(root, root));
        assertFalse(SpaceBootstrap.isCustomSpaceOrigin("http://team.corp.example", root));
        assertFalse(SpaceBootstrap.isCustomSpaceOrigin("https://team.corp.example:8443", root));
        assertFalse(SpaceBootstrap.isCustomSpaceOrigin("https://127.0.0.1", root));
        assertFalse(SpaceBootstrap.isCustomSpaceOrigin("https://localhost", root));
        assertFalse(SpaceBootstrap.isCustomSpaceOrigin(custom, "https://localhost"));
        assertFalse(SpaceBootstrap.isCustomSpaceOrigin(custom, "https://127.0.0.1"));
        assertFalse(SpaceBootstrap.isCustomSpaceOrigin(custom, "https://169.254.169.254"));

        // Unattested bootstrap fails closed; candidate extractor surfaces root for HTTPS attestation.
        String json = "{\"address_mode\":\"subdomain\",\"root_origin\":\"" + root + "\"}";
        assertNull(SpaceBootstrap.parse(custom, json));
        assertNull(SpaceBootstrap.of(custom, SpaceBootstrap.MODE_SUBDOMAIN, root, false));
        assertEquals(root, SpaceBootstrap.extractCustomDomainRootCandidate(custom, json));

        SpaceBootstrap verified = SpaceBootstrap.of(custom, SpaceBootstrap.MODE_SUBDOMAIN, root, true);
        assertNotNull(verified);
        assertTrue(verified.isSubdomain());
        assertTrue(verified.isCustomDomain());
        assertEquals(root, verified.rootOrigin());

        // Handoff refuses unattested custom origins and allows attested ones.
        String handoffUrl = custom + "/__auth?code=one-time-secret";
        assertNull(SpaceBootstrap.parseSpaceHandoff(root, handoffUrl));
        SpaceBootstrap.Handoff allowed = SpaceBootstrap.parseSpaceHandoff(
            root,
            handoffUrl,
            java.util.Collections.singleton(custom)
        );
        assertNotNull(allowed);
        assertEquals(custom, allowed.origin());
        assertEquals(handoffUrl, allowed.url());
        assertTrue(allowed.isCustomDomain());

        SpaceBootstrap.Handoff candidate = SpaceBootstrap.parseCustomHandoffCandidate(root, handoffUrl);
        assertNotNull(candidate);
        assertEquals(custom, candidate.origin());
        assertTrue(candidate.isCustomDomain());
        assertNull(
            SpaceBootstrap.parseCustomHandoffCandidate(
                root,
                "https://team.neha.corp.example/__auth?code=one-time-secret"
            )
        );
    }

    @Test
    public void crossRuntimeParityFixtureMatchesRoutingHandoffAndCookieRules() throws Exception {
        Map<String, Object> fixture = loadParityFixture();

        List<Map<String, Object>> consolePaths = entryList(fixture, "console_paths");
        assertTrue(!consolePaths.isEmpty());
        for (Map<String, Object> entry : consolePaths) {
            String path = (String) entry.get("path");
            boolean expected = ((Boolean) entry.get("is_console")).booleanValue();
            assertEquals("console_paths: " + path, expected, SpaceBootstrap.isConsolePath(path));
        }

        List<Map<String, Object>> subdomainLabels = entryList(fixture, "subdomain_labels");
        assertTrue(!subdomainLabels.isEmpty());
        for (Map<String, Object> entry : subdomainLabels) {
            String label = (String) entry.get("label");
            boolean expected = ((Boolean) entry.get("valid")).booleanValue();
            assertEquals(
                "subdomain_labels: " + label,
                expected,
                SpaceBootstrap.isDirectSubdomainOf("https://" + label + ".example.com", "https://example.com")
            );
        }

        List<Map<String, Object>> directSubdomains = entryList(fixture, "direct_subdomains");
        assertTrue(!directSubdomains.isEmpty());
        for (Map<String, Object> entry : directSubdomains) {
            String root = (String) entry.get("root");
            String candidate = (String) entry.get("candidate");
            boolean expected = ((Boolean) entry.get("allowed")).booleanValue();
            assertEquals(
                "direct_subdomains: " + root + " <- " + candidate,
                expected,
                SpaceBootstrap.isDirectSubdomainOf(candidate, root)
            );
        }

        List<Map<String, Object>> rootHandoffs = entryList(fixture, "root_handoffs");
        assertTrue(!rootHandoffs.isEmpty());
        for (Map<String, Object> entry : rootHandoffs) {
            String root = (String) entry.get("root");
            String url = (String) entry.get("url");
            String expectedOrigin = (String) entry.get("expected_origin");
            String expectedUrl = (String) entry.get("expected_url");
            SpaceBootstrap.Handoff actual = SpaceBootstrap.parseSpaceHandoff(root, url);
            if (expectedOrigin == null) {
                assertNull("root_handoffs expected null: " + url, actual);
            } else {
                assertNotNull("root_handoffs expected match: " + url, actual);
                assertEquals("root_handoffs origin: " + url, expectedOrigin, actual.origin());
                assertEquals("root_handoffs url: " + url, expectedUrl, actual.url());
            }
        }

        List<Map<String, Object>> canonicalLogins = entryList(fixture, "canonical_root_logins");
        assertTrue(!canonicalLogins.isEmpty());
        for (Map<String, Object> entry : canonicalLogins) {
            String root = (String) entry.get("root");
            String url = (String) entry.get("url");
            boolean expected = ((Boolean) entry.get("allowed")).booleanValue();
            assertEquals(
                "canonical_root_logins: " + url,
                expected,
                SpaceBootstrap.isCanonicalRootLogin(root, url)
            );
        }

        List<Map<String, Object>> spaceToRoot = entryList(fixture, "space_to_root_targets");
        assertTrue(!spaceToRoot.isEmpty());
        for (Map<String, Object> entry : spaceToRoot) {
            String root = (String) entry.get("root");
            String url = (String) entry.get("url");
            boolean expected = ((Boolean) entry.get("allowed")).booleanValue();
            assertEquals(
                "space_to_root_targets: " + url,
                expected,
                SpaceBootstrap.isSpaceToRootTarget(root, url)
            );
        }

        List<Map<String, Object>> cookies = entryList(fixture, "cookies");
        assertTrue(!cookies.isEmpty());
        for (Map<String, Object> entry : cookies) {
            String name = (String) entry.get("name");
            boolean expectedHost = ((Boolean) entry.get("is_host")).booleanValue();
            boolean expectedSpace = ((Boolean) entry.get("is_space")).booleanValue();
            assertEquals("cookies host: " + name, expectedHost, SpaceBootstrap.isHostCookieName(name));
            assertEquals("cookies space: " + name, expectedSpace, SpaceBootstrap.isSpaceCookieName(name));
        }
    }

    @SuppressWarnings("unchecked")
    static List<Map<String, Object>> entryList(Map<String, Object> fixture, String key) {
        Object value = fixture.get(key);
        assertNotNull("missing fixture section: " + key, value);
        return (List<Map<String, Object>>) value;
    }

    @SuppressWarnings("unchecked")
    static Map<String, Object> loadParityFixture() throws IOException {
        File dir = new File(System.getProperty("user.dir")).getAbsoluteFile();
        File target = null;
        while (dir != null) {
            File candidate = new File(dir, "crates/neha/fixtures/cross-runtime-parity.json");
            if (candidate.isFile()) {
                target = candidate;
                break;
            }
            dir = dir.getParentFile();
        }
        if (target == null) {
            throw new IOException("could not locate crates/neha/fixtures/cross-runtime-parity.json");
        }
        String content = new String(Files.readAllBytes(target.toPath()), StandardCharsets.UTF_8);
        return (Map<String, Object>) new FixtureJsonParser(content).parseRoot();
    }

    /** Minimal Java 8 stdlib-only RFC 8259 JSON parser for shared golden fixtures. */
    private static final class FixtureJsonParser {
        private final String source;
        private int offset;

        FixtureJsonParser(String source) {
            this.source = source;
        }

        Object parseRoot() {
            Object value = parseValue();
            skipWhitespace();
            if (offset != source.length()) {
                throw new IllegalArgumentException("trailing JSON content at offset " + offset);
            }
            return value;
        }

        private Object parseValue() {
            skipWhitespace();
            if (offset >= source.length()) {
                throw new IllegalArgumentException("unexpected end of JSON");
            }
            char current = source.charAt(offset);
            if (current == '{') return parseObject();
            if (current == '[') return parseArray();
            if (current == '"') return parseString();
            if (current == 't') {
                expectLiteral("true");
                return Boolean.TRUE;
            }
            if (current == 'f') {
                expectLiteral("false");
                return Boolean.FALSE;
            }
            if (current == 'n') {
                expectLiteral("null");
                return null;
            }
            throw new IllegalArgumentException("unsupported JSON token '" + current + "' at " + offset);
        }

        private Map<String, Object> parseObject() {
            expect('{');
            Map<String, Object> map = new LinkedHashMap<String, Object>();
            skipWhitespace();
            if (consume('}')) return map;
            do {
                String key = parseString();
                expect(':');
                map.put(key, parseValue());
            } while (consume(','));
            expect('}');
            return map;
        }

        private List<Object> parseArray() {
            expect('[');
            List<Object> list = new ArrayList<Object>();
            skipWhitespace();
            if (consume(']')) return list;
            do {
                list.add(parseValue());
            } while (consume(','));
            expect(']');
            return list;
        }

        private String parseString() {
            expect('"');
            StringBuilder out = new StringBuilder();
            while (offset < source.length()) {
                char ch = source.charAt(offset++);
                if (ch == '"') return out.toString();
                if (ch != '\\') {
                    out.append(ch);
                    continue;
                }
                if (offset >= source.length()) {
                    throw new IllegalArgumentException("unterminated escape");
                }
                char esc = source.charAt(offset++);
                switch (esc) {
                    case '"':
                        out.append('"');
                        break;
                    case '\\':
                        out.append('\\');
                        break;
                    case '/':
                        out.append('/');
                        break;
                    case 'b':
                        out.append('\b');
                        break;
                    case 'f':
                        out.append('\f');
                        break;
                    case 'n':
                        out.append('\n');
                        break;
                    case 'r':
                        out.append('\r');
                        break;
                    case 't':
                        out.append('\t');
                        break;
                    case 'u':
                        if (offset + 4 > source.length()) {
                            throw new IllegalArgumentException("incomplete unicode escape");
                        }
                        out.append((char) Integer.parseInt(source.substring(offset, offset + 4), 16));
                        offset += 4;
                        break;
                    default:
                        throw new IllegalArgumentException("unknown escape \\" + esc);
                }
            }
            throw new IllegalArgumentException("unterminated string");
        }

        private void expect(char expected) {
            skipWhitespace();
            if (offset >= source.length() || source.charAt(offset) != expected) {
                throw new IllegalArgumentException("expected '" + expected + "' at " + offset);
            }
            offset++;
        }

        private boolean consume(char expected) {
            skipWhitespace();
            if (offset < source.length() && source.charAt(offset) == expected) {
                offset++;
                return true;
            }
            return false;
        }

        private void expectLiteral(String literal) {
            if (!source.startsWith(literal, offset)) {
                throw new IllegalArgumentException("expected " + literal + " at " + offset);
            }
            offset += literal.length();
        }

        private void skipWhitespace() {
            while (offset < source.length()) {
                char ch = source.charAt(offset);
                if (ch != ' ' && ch != '\n' && ch != '\r' && ch != '\t') break;
                offset++;
            }
        }
    }
}
