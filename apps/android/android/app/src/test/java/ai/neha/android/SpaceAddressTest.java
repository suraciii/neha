package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;
import static org.junit.Assert.fail;

import java.util.List;
import java.util.Map;
import org.junit.Test;

public class SpaceAddressTest {

    @Test
    public void httpsAddressBecomesOneOrigin() {
        SpaceAddress address = SpaceAddress.parse("https://space.example.com");
        assertEquals("https://space.example.com/", address.page());
        assertEquals("https://space.example.com", address.origin());
    }

    @Test
    public void directPeerOriginUsesTheOrdinaryHttpsRules() {
        SpaceAddress address = SpaceAddress.parse(
            "https://27loajpwfzhrnydt.p2p.neha.invalid/chats/1?tab=files"
        );
        assertEquals("https://27loajpwfzhrnydt.p2p.neha.invalid", address.origin());
        assertEquals(
            "https://27loajpwfzhrnydt.p2p.neha.invalid/chats/1?tab=files",
            address.page()
        );
    }

    @Test
    public void invitationKeepsItsPathQueryAndFragment() {
        SpaceAddress address = SpaceAddress.parse("https://space.example.com/invite?lang=zh#s3cret");
        assertEquals("https://space.example.com/invite?lang=zh#s3cret", address.page());
        assertEquals("https://space.example.com", address.origin());
    }

    @Test
    public void connectLinkKeepsItsPairQueryAndDropsItFromTheOrigin() {
        SpaceAddress address = SpaceAddress.parse("https://pc.ts.net/connect?pair=abc");
        assertEquals("https://pc.ts.net/connect?pair=abc", address.page());
        assertEquals("https://pc.ts.net", address.origin());
    }

    @Test
    public void connectLinkFollowsTheSameAddressRulesAsTypedInput() {
        try {
            SpaceAddress.parse("http://pc.ts.net/connect?pair=abc");
            fail("http on a public host must be refused");
        } catch (IllegalArgumentException error) {
            assertEquals(SpaceAddress.SCHEME, error.getMessage());
        }
        try {
            SpaceAddress.parse("https://user:pass@pc.ts.net/connect?pair=abc");
            fail("credentials must be refused");
        } catch (IllegalArgumentException error) {
            assertEquals(SpaceAddress.CREDENTIALS, error.getMessage());
        }
    }

    @Test
    public void loopbackMayUseHttp() {
        assertEquals("http://127.0.0.1:7612", SpaceAddress.parse("http://127.0.0.1:7612/").origin());
        assertEquals("http://localhost:7612", SpaceAddress.parse("http://localhost:7612/").origin());
        assertEquals("http://neha-abc123.localhost:7612", SpaceAddress.parse("http://neha-abc123.localhost:7612/").origin());
    }

    @Test
    public void ipv6LoopbackMayUseHttp() {
        assertEquals("http://[::1]:7612", SpaceAddress.parse("http://[::1]:7612/").origin());
    }

    @Test
    public void publicAddressMustUseHttps() {
        try {
            SpaceAddress.parse("http://space.example.com");
            fail("http on a public host must be refused");
        } catch (IllegalArgumentException error) {
            assertEquals(SpaceAddress.SCHEME, error.getMessage());
        }
    }

    @Test
    public void credentialsAreRefused() {
        try {
            SpaceAddress.parse("https://user:pass@space.example.com");
            fail("credentials must be refused");
        } catch (IllegalArgumentException error) {
            assertEquals(SpaceAddress.CREDENTIALS, error.getMessage());
        }
    }

    @Test
    public void nonHttpSchemesAreRefused() {
        try {
            SpaceAddress.parse("ftp://space.example.com");
            fail("ftp must be refused");
        } catch (IllegalArgumentException error) {
            assertEquals(SpaceAddress.INVALID, error.getMessage());
        }
    }

    @Test
    public void addressWithoutASchemeIsRefused() {
        try {
            SpaceAddress.parse("space.example.com");
            fail("a bare host must be refused");
        } catch (IllegalArgumentException error) {
            assertEquals(SpaceAddress.INVALID, error.getMessage());
        }
    }

    @Test
    public void emptyInputNamesTheField() {
        try {
            SpaceAddress.parse("   ");
            fail("empty input must be refused");
        } catch (IllegalArgumentException error) {
            assertEquals(SpaceAddress.EMPTY, error.getMessage());
        }
    }

    @Test
    public void defaultPortsAreLeftOut() {
        assertEquals("https://space.example.com", SpaceAddress.parse("https://space.example.com:443/").origin());
        assertEquals("http://127.0.0.1", SpaceAddress.parse("http://127.0.0.1:80/").origin());
    }

    @Test
    public void schemeAndHostAreCaseInsensitive() {
        SpaceAddress address = SpaceAddress.parse("HTTPS://SPACE.Example.COM/Chat");
        assertEquals("https://space.example.com/Chat", address.page());
    }

    @Test
    public void sameOriginComparesTheNormalizedOrigin() {
        assertTrue(SpaceAddress.sameOrigin("https://SPACE.example.com/chat", "https://space.example.com"));
        assertTrue(SpaceAddress.sameOrigin("https://space.example.com:443/", "https://space.example.com"));
        assertFalse(SpaceAddress.sameOrigin("http://space.example.com", "https://space.example.com"));
        assertFalse(SpaceAddress.sameOrigin("https://space.example.com:8443", "https://space.example.com"));
    }

    @Test
    public void hostnameIdentityIgnoresPortAndScheme() {
        assertEquals("space.example.com", SpaceAddress.hostnameOf("https://space.example.com:8443/chat"));
        assertEquals("space.example.com", SpaceAddress.hostnameOf("https://space.example.com/chat"));
        assertEquals("localhost", SpaceAddress.hostnameOf("http://localhost:7612"));
        assertEquals("localhost", SpaceAddress.hostnameOf("https://localhost:7613"));
    }

    @Test
    public void labelShowsTheHostnameAndAnyNonDefaultPort() {
        assertEquals("space.example.com", SpaceAddress.labelOf("https://space.example.com:443/"));
        assertEquals("space.example.com:8443", SpaceAddress.labelOf("https://space.example.com:8443/chat"));
        assertEquals("[::1]:7612", SpaceAddress.labelOf("http://[::1]:7612/"));
    }

    @Test
    public void sameDocumentAllowsAnInvitationFragmentButNotAPathChangeOrRetry() {
        assertTrue(
            SpaceAddress.sameDocument(
                "https://space.example.com/",
                "https://space.example.com/#invite-secret"
            )
        );
        assertTrue(
            SpaceAddress.sameDocument(
                "https://space.example.com/invite?lang=zh",
                "https://space.example.com/invite?lang=zh#invite-secret"
            )
        );
        assertFalse(
            SpaceAddress.sameDocument(
                "https://space.example.com/",
                "https://space.example.com/invite#invite-secret"
            )
        );
        assertFalse(
            SpaceAddress.sameDocument(
                "https://space.example.com/",
                "https://second.example.com/#invite-secret"
            )
        );
        assertFalse(
            SpaceAddress.sameDocument("https://space.example.com/", "https://space.example.com/")
        );
    }

    @Test
    public void canonicalLocalRedirectIsTheOneAcceptedHostChange() {
        assertTrue(
            SpaceAddress.canonicalLocalRedirect(
                "http://127.0.0.1:7612",
                "http://neha-0a1b2c.localhost:7612/"
            )
        );
        assertFalse(
            SpaceAddress.canonicalLocalRedirect(
                "http://127.0.0.1:7612",
                "http://neha-0a1b2c.localhost:7613/"
            )
        );
        assertFalse(
            SpaceAddress.canonicalLocalRedirect(
                "https://space.example.com",
                "http://neha-0a1b2c.localhost:7612/"
            )
        );
    }

    @Test
    public void canonicalLocalRedirectRequiresHttpAndValidMatchingPorts() {
        assertFalse(
            SpaceAddress.canonicalLocalRedirect(
                "http://127.0.0.1:7612",
                "https://neha-0a1b2c.localhost:7612/"
            )
        );
        assertFalse(
            SpaceAddress.canonicalLocalRedirect(
                "https://127.0.0.1:7612",
                "http://neha-0a1b2c.localhost:7612/"
            )
        );
        assertFalse(
            SpaceAddress.canonicalLocalRedirect(
                "http://127.0.0.1:7612",
                "http://neha-0a1b2c.localhost:65536/"
            )
        );
        assertFalse(
            SpaceAddress.canonicalLocalRedirect(
                "http://127.0.0.1:65536",
                "http://neha-0a1b2c.localhost:65536/"
            )
        );
        assertTrue(
            SpaceAddress.canonicalLocalRedirect(
                "http://127.0.0.1",
                "http://neha-0a1b2c.localhost:80/"
            )
        );
    }

    @Test
    public void crossRuntimeParityFixtureMatchesCanonicalLocalRedirects() throws Exception {
        Map<String, Object> fixture = SpaceBootstrapTest.loadParityFixture();
        List<Map<String, Object>> cases = SpaceBootstrapTest.entryList(fixture, "canonical_local_redirects");
        assertTrue(!cases.isEmpty());
        for (Map<String, Object> entry : cases) {
            String from = (String) entry.get("from");
            String next = (String) entry.get("next");
            boolean expected = ((Boolean) entry.get("allowed")).booleanValue();
            assertEquals(
                "canonical_local_redirects: " + from + " -> " + next,
                expected,
                SpaceAddress.canonicalLocalRedirect(from, next)
            );
        }
    }
}
