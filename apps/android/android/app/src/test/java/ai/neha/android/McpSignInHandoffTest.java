package ai.neha.android;

import static org.junit.Assert.assertEquals;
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
}
