package ai.neha.android;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.Base64;
import java.util.Map;

/**
 * The relay grant a direct Space hands a paired device, and how the shell
 * keeps it fresh.
 *
 * <p>A Space behind a signed-ticket relay signs a grant that lasts a month.
 * Inside the last ten days the shell asks the Space for a new one through the
 * running bridge, exactly as a page would, and saves it before the native
 * library applies it. Only a {@code neha-grant/1:} token can be read this
 * way: a static relay token or a pairing ticket has no expiry here and is
 * never renewed. Nothing in this class logs or echoes a token.
 *
 * <p>This class is plain Java so the policy is unit-tested with a fake socket.
 */
final class DirectGrant {

    /** How long before a grant expires the shell asks for a new one. */
    static final long RENEW_MARGIN_SECONDS = 10L * 24 * 60 * 60;
    /** The Space's renewal endpoint, reached through the bridge. */
    static final String RENEW_PATH = Endpoints.Host.DIRECT_RENEW_GRANT;
    /** Largest renewal answer accepted; a real one is a few hundred bytes. */
    private static final int MAX_RESPONSE_BYTES = 16 * 1024;
    private static final String GRANT_PREFIX = "neha-grant/1:";
    /** A 32-byte Space key, an 8-byte expiry, a 16-byte nonce, a 64-byte signature. */
    private static final int GRANT_BYTES = 32 + 8 + 16 + 64;

    private DirectGrant() {}

    /** Whether the saved relay grant expires within the renewal margin. */
    static boolean needsRenewal(String relayToken, long nowUnixSeconds) {
        Long expiresAt = grantExpiry(relayToken);
        if (expiresAt == null || expiresAt < 0) return false;
        return expiresAt - nowUnixSeconds < RENEW_MARGIN_SECONDS;
    }

    /**
     * How long until this grant enters the renewal margin, in milliseconds.
     *
     * Returns zero when it is already due and {@code -1} when the token is not
     * a signed grant (a static relay token or a bootstrap ticket).
     */
    static long renewalDelayMillis(String relayToken, long nowUnixSeconds) {
        Long expiresAt = grantExpiry(relayToken);
        if (expiresAt == null || expiresAt < 0) return -1;
        long renewAt = expiresAt - RENEW_MARGIN_SECONDS;
        if (renewAt <= nowUnixSeconds) return 0;
        long seconds = renewAt - nowUnixSeconds;
        return seconds > Long.MAX_VALUE / 1000 ? Long.MAX_VALUE : seconds * 1000;
    }

    /** The absolute expiry inside a {@code neha-grant/1:} token, or null for any other text. */
    static Long grantExpiry(String relayToken) {
        if (relayToken == null) return null;
        String token = relayToken.trim();
        if (!token.startsWith(GRANT_PREFIX)) return null;
        byte[] bytes;
        try {
            bytes = Base64.getUrlDecoder().decode(token.substring(GRANT_PREFIX.length()));
        } catch (IllegalArgumentException notBase64) {
            return null;
        }
        if (bytes.length != GRANT_BYTES) return null;
        long expiresAt = 0;
        for (int index = 32; index < 40; index++) {
            expiresAt = (expiresAt << 8) | (bytes[index] & 0xff);
        }
        return expiresAt;
    }

    /**
     * Asks the Space behind {@code bridge} for a renewed grant.
     *
     * <p>Returns the renewed token, or null when the Space's relay does not use signed tickets
     * or it declined; only a transport failure throws. The request carries {@code cookieHeader}
     * to the bridge alone.
     */
    static String renew(
        BridgeInfo bridge,
        String cookieHeader,
        BridgeHttp.Opener opener,
        int timeoutMs
    ) throws IOException {
        try (BridgeHttp.Response response = BridgeHttp.request(
            bridge,
            cookieHeader,
            "POST",
            RENEW_PATH,
            bridge.url(),
            "application/json",
            "{}".getBytes(StandardCharsets.UTF_8),
            null,
            opener,
            timeoutMs
        )) {
            if (response.status != 200) return null;
            return renewedToken(readBounded(response.body(), MAX_RESPONSE_BYTES));
        }
    }

    /** The renewed grant in a renewal answer, or null when the answer carries none. */
    static String renewedToken(String json) {
        Map<String, Object> object;
        try {
            object = JsonValues.parseObject(json);
        } catch (IllegalArgumentException malformed) {
            return null;
        }
        Object raw = object.get("relay_token");
        if (!(raw instanceof String)) return null;
        String token = (String) raw;
        return grantExpiry(token) == null ? null : token;
    }

    private static String readBounded(InputStream input, int maxBytes) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[1024];
        int total = 0;
        int read;
        while ((read = input.read(buffer)) >= 0) {
            if (read == 0) continue;
            total += read;
            if (total > maxBytes) throw new IOException("The Space's renewal answer is too large.");
            out.write(buffer, 0, read);
        }
        return new String(out.toByteArray(), StandardCharsets.UTF_8);
    }
}
