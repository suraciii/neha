package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;

import org.junit.Test;

public final class McpSignInHandoffTest {

    private static final String TICKET = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMN";
    private static final String SIGN_IN = "11111111-2222-3333-4444-555555555555";

    @Test
    public void addsAndroidReturnOnlyToTicketedBindUrls() {
        assertEquals(
            "https://neha.example.com/api/mcp/signin/bind?sign_in="
                + SIGN_IN
                + "&ticket="
                + TICKET
                + "&app_return=android",
            McpSignInHandoff.androidBindUrl(
                "https://neha.example.com/api/mcp/signin/bind?sign_in="
                    + SIGN_IN
                    + "&ticket="
                    + TICKET
            )
        );
        // A loopback development Space uses http on 127.0.0.1.
        assertEquals(
            "http://127.0.0.1:7612/api/mcp/signin/bind?sign_in=abc-123&ticket="
                + TICKET
                + "&app_return=android",
            McpSignInHandoff.androidBindUrl(
                "http://127.0.0.1:7612/api/mcp/signin/bind?sign_in=abc-123&ticket=" + TICKET
            )
        );
    }

    @Test
    public void refusesUrlsWithoutATicketOrWithAnotherPathOrMarker() {
        String base = "https://neha.example.com/api/mcp/signin/bind";
        assertNull(McpSignInHandoff.androidBindUrl(null));
        assertNull(McpSignInHandoff.androidBindUrl(base + "?sign_in=" + SIGN_IN));
        assertNull(McpSignInHandoff.androidBindUrl(base + "?sign_in=" + SIGN_IN + "&ticket=short"));
        assertNull(McpSignInHandoff.androidBindUrl(base + "?ticket=" + TICKET));
        assertNull(
            McpSignInHandoff.androidBindUrl(
                base + "?sign_in=" + SIGN_IN + "&sign_in=again&ticket=" + TICKET
            )
        );
        assertNull(
            McpSignInHandoff.androidBindUrl(
                base + "?sign_in=" + SIGN_IN + "&ticket=" + TICKET + "&app_return=android"
            )
        );
        assertNull(
            McpSignInHandoff.androidBindUrl(
                "https://neha.example.com/api/mcp/signin/" + SIGN_IN + "/callback?ticket=" + TICKET
            )
        );
        assertNull(
            McpSignInHandoff.androidBindUrl(
                "https://neha.example.com/api/host/oauth/google/start?ticket=" + TICKET
            )
        );
        assertNull(
            McpSignInHandoff.androidBindUrl(
                base + "?sign_in=" + SIGN_IN + "&ticket=" + TICKET + "#frag"
            )
        );
        assertNull(
            McpSignInHandoff.androidBindUrl(
                "https://user:pass@neha.example.com/api/mcp/signin/bind?sign_in="
                    + SIGN_IN
                    + "&ticket="
                    + TICKET
            )
        );
        assertNull(McpSignInHandoff.androidBindUrl("neha://auth-done"));
    }

    @Test
    public void refusesDirectSpaceBridgeAndPeerOrigins() {
        String query = "/api/mcp/signin/bind?sign_in=" + SIGN_IN + "&ticket=" + TICKET;
        assertNull(
            McpSignInHandoff.androidBindUrl(
                "http://neha-peer-abcdefghijklmnop.localhost:7612" + query
            )
        );
        assertNull(
            McpSignInHandoff.androidBindUrl(
                "https://abcdefghijklmnop.p2p.neha.invalid" + query
            )
        );
    }

    @Test
    public void acceptsOnlyExactSignInAndTicketParameters() {
        String base = "https://neha.example.com/api/mcp/signin/bind";
        String valid = base + "?sign_in=" + SIGN_IN + "&ticket=" + TICKET;
        assertEquals(valid + "&app_return=android", McpSignInHandoff.androidBindUrl(valid));
        assertNull(McpSignInHandoff.androidBindUrl(valid + "&extra=1"));
        assertNull(McpSignInHandoff.androidBindUrl(valid + "&app%5Freturn=android"));
        assertNull(McpSignInHandoff.androidBindUrl(valid + "&"));
        assertNull(
            McpSignInHandoff.androidBindUrl(
                base + "?sign_in=" + SIGN_IN + "&&ticket=" + TICKET
            )
        );
        assertNull(
            McpSignInHandoff.androidBindUrl(
                base + "?sign_in=" + SIGN_IN + "&ticket=" + TICKET + "&ticket=" + TICKET
            )
        );
        assertNull(
            McpSignInHandoff.androidBindUrl(base + "?sign_in=" + SIGN_IN + "&ticket")
        );
    }

    @Test
    public void enforcesTicketLengthBounds() {
        String prefix = "https://neha.example.com/api/mcp/signin/bind?sign_in=" + SIGN_IN + "&ticket=";
        assertNull(McpSignInHandoff.androidBindUrl(prefix + ticket(21)));
        assertNotNull(McpSignInHandoff.androidBindUrl(prefix + ticket(22)));
        assertNotNull(McpSignInHandoff.androidBindUrl(prefix + ticket(128)));
        assertNull(McpSignInHandoff.androidBindUrl(prefix + ticket(129)));
    }

    private static String ticket(int length) {
        StringBuilder sb = new StringBuilder(length);
        for (int i = 0; i < length; i++) sb.append('a');
        return sb.toString();
    }
}
