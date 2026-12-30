package ai.neha.android;

import java.io.IOException;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;

/**
 * Status-only JSON request path for the Push transports.
 *
 * <p>Subscription endpoints answer 2xx before their body is written, and the
 * shell only needs the status code. This path never reads the response body,
 * so a delayed or stalled body cannot turn an accepted subscription into a
 * failure. It is plain Java so the timeout behavior is unit-tested without
 * Android.
 */
final class PushHttpStatus {

    static final int NETWORK_TIMEOUT_MS = 8000;

    private PushHttpStatus() {}

    /** Sends one JSON request and returns only its status code, or -1 on failure. */
    static int sendJson(
        String method,
        String urlString,
        String origin,
        String cookieHeader,
        String jsonBody
    ) {
        return sendJson(method, urlString, origin, cookieHeader, jsonBody, NETWORK_TIMEOUT_MS);
    }

    /** Same as {@link #sendJson}, with an explicit connect/read timeout for tests. */
    static int sendJson(
        String method,
        String urlString,
        String origin,
        String cookieHeader,
        String jsonBody,
        int timeoutMs
    ) {
        HttpURLConnection conn = null;
        try {
            byte[] payload = jsonBody.getBytes(StandardCharsets.UTF_8);
            conn = (HttpURLConnection) new URL(urlString).openConnection();
            conn.setRequestMethod(method);
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(timeoutMs);
            conn.setReadTimeout(timeoutMs);
            conn.setRequestProperty("Accept", "application/json");
            conn.setRequestProperty("Content-Type", "application/json");
            if (origin != null) conn.setRequestProperty("Origin", origin);
            if (cookieHeader != null) conn.setRequestProperty("Cookie", cookieHeader);
            conn.setDoOutput(true);
            conn.setFixedLengthStreamingMode(payload.length);
            try (OutputStream out = conn.getOutputStream()) {
                out.write(payload);
            }
            return conn.getResponseCode();
        } catch (IOException | RuntimeException ignored) {
            return -1;
        } finally {
            if (conn != null) conn.disconnect();
        }
    }
}
