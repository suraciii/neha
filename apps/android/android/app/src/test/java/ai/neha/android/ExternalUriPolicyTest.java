package ai.neha.android;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class ExternalUriPolicyTest {

    @Test
    public void allowsExplicitWebMailtoAndTelSchemes() {
        assertTrue(ExternalUriPolicy.isAllowed("https://example.com"));
        assertTrue(ExternalUriPolicy.isAllowed("HTTPS://example.com:8443/path?a=1#frag"));
        assertTrue(ExternalUriPolicy.isAllowed("http://example.com/login"));
        assertTrue(ExternalUriPolicy.isAllowed("https://[2001:db8::1]/status"));
        assertTrue(ExternalUriPolicy.isAllowed("mailto:support@example.com"));
        assertTrue(ExternalUriPolicy.isAllowed("MAILTO:support@example.com?subject=Help"));
        assertTrue(ExternalUriPolicy.isAllowed("tel:+1-555-0100"));
        assertTrue(ExternalUriPolicy.isAllowed("TEL:5550100"));
    }

    @Test
    public void rejectsDangerousAndUnknownSchemes() {
        String[] blocked = new String[] {
            "file:///etc/passwd",
            "content://ai.neha.android.fileprovider/cache/secret",
            "intent://scan/#Intent;scheme=neha;end",
            "neha://open?space=https://space.example.com",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "blob:https://example.com/1234",
            "market://details?id=com.example.app",
            "about:blank",
            "sms:+15550100",
            "ftp://example.com/file",
            "example.com/no-scheme",
            "://missing-scheme",
            "",
            null,
        };
        for (String uri : blocked) {
            assertFalse("expected blocked: " + uri, ExternalUriPolicy.isAllowed(uri));
        }
    }

    @Test
    public void rejectsMalformedWebMailtoAndTelUris() {
        String[] malformed = new String[] {
            "https:///missing-host",
            "http://:80/missing-host",
            "https:opaque-no-slashes",
            "https://example.com/has space",
            " https://example.com",
            "https://example.com\nX-Injected: 1",
            "https://example.com/\u0000null",
            "https://example.com/\u007fdel",
            "mailto:",
            "mailto:   ",
            "mailto://evil.example.com",
            "mailto:user@example.com\r\nbcc:attacker@example.com",
            "tel:",
            "tel:   ",
            "tel://evil.example.com",
            "tel:abc",
            "tel:+15550100\n",
        };
        for (String uri : malformed) {
            assertFalse("expected rejected: " + uri, ExternalUriPolicy.isAllowed(uri));
        }
    }

    @Test
    public void allowsWhatwgQueryFragmentAndUnderscoreHosts() {
        assertTrue(ExternalUriPolicy.isAllowed("https://example.com/?query=a|b"));
        assertTrue(ExternalUriPolicy.isAllowed("https://example.com/?left={%22a%22:1}"));
        assertTrue(ExternalUriPolicy.isAllowed("https://example.com/?caret=^&filter[a]=1"));
        assertTrue(ExternalUriPolicy.isAllowed("https://example.com/a|b/{c}/[d]#frag^"));
        assertTrue(ExternalUriPolicy.isAllowed("https://grafana_prod.example.com/dashboard"));
        assertTrue(ExternalUriPolicy.isAllowed("http://my_service:8080/path"));
        assertTrue(ExternalUriPolicy.isAllowed("https://[2001:db8::1]:8443/status"));
    }

    @Test
    public void rejectsBackslashUserinfoPortAndIpv6AuthorityAbuse() {
        String[] malformed = new String[] {
            "https://evil.com\\@good.com/",
            "https://evil.com\\foo",
            "https://a@b@example.com/",
            "https://example.com:",
            "https://example.com:0/",
            "https://example.com:65536/",
            "https://example.com:abc/",
            "https://[]/",
            "https://[::1/",
            "https://[::1]foo/",
            "https://[not-ipv6]/",
        };
        for (String uri : malformed) {
            assertFalse("expected rejected: " + uri, ExternalUriPolicy.isAllowed(uri));
        }
    }
}
