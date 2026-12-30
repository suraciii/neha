package ai.neha.android;

import android.webkit.CookieManager;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;

/**
 * Shared HTTP plumbing for the two Push transports.
 *
 * <p>The built-in relay client and UnifiedPush use the same bounded
 * {@code HttpURLConnection} calls, the same authenticated {@code Transport}
 * shape, and the same WebView cookie selection. Each manager keeps its own
 * relay or UnifiedPush protocol logic; this class owns only the transport.
 */
final class PushHttpClient {

    static final int NETWORK_TIMEOUT_MS = 8000;
    static final int MAX_STATUS_BYTES = 16 * 1024;
    static final int MAX_RESPONSE_BYTES = 16 * 1024;
    static final int MAX_JSON_BYTES = 8 * 1024 * 1024;

    private PushHttpClient() {}

    /** The authenticated HTTP path to one Space, either HTTPS or its foreground local bridge. */
    interface Transport {
        String cookieHeader();

        HttpResult get(String path) throws IOException;

        int json(String method, String path, String body) throws IOException;
    }

    /** One bounded HTTP answer; {@code body} is null for a non-2xx or failed call. */
    static final class HttpResult {
        final int status;
        final String body;

        HttpResult(int status, String body) {
            this.status = status;
            this.body = body;
        }
    }

    /** A transport for one short-lived direct bridge; its cookie never leaves the shell. */
    static Transport bridgeTransport(BridgeInfo bridge, String cookieHeader) {
        if (bridge == null || cookieHeader == null) return null;
        return new BridgeTransport(bridge, cookieHeader);
    }

    /** A transport over the normal WebView cookie session for one origin. */
    static Transport hostTransport(String origin, String cookieHeader) {
        return new HostTransport(origin, cookieHeader);
    }

    /** The Space and Host cookies for one origin, or null when there are none. */
    static String authCookiesFor(String origin) {
        String all;
        try {
            all = CookieManager.getInstance().getCookie(origin);
        } catch (RuntimeException ignored) {
            return null;
        }
        if (all == null || all.isEmpty()) return null;
        String space = SpaceBootstrap.spaceCookies(all);
        String host = SpaceBootstrap.hostCookies(all);
        if (space != null && host != null) return space + "; " + host;
        return space != null ? space : host;
    }

    /** GETs one JSON answer; a null {@code origin} omits the Origin header. */
    static HttpResult httpGet(String urlString, String origin, String cookieHeader) {
        HttpURLConnection conn = null;
        try {
            conn = (HttpURLConnection) new URL(urlString).openConnection();
            conn.setRequestMethod("GET");
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(NETWORK_TIMEOUT_MS);
            conn.setReadTimeout(NETWORK_TIMEOUT_MS);
            conn.setRequestProperty("Accept", "application/json");
            if (origin != null) conn.setRequestProperty("Origin", origin);
            if (cookieHeader != null) conn.setRequestProperty("Cookie", cookieHeader);
            int status = conn.getResponseCode();
            if (status < 200 || status >= 300) return new HttpResult(status, null);
            try (InputStream in = conn.getInputStream()) {
                return new HttpResult(status, readBounded(in, MAX_STATUS_BYTES));
            }
        } catch (IOException | RuntimeException ignored) {
            return new HttpResult(-1, null);
        } finally {
            if (conn != null) conn.disconnect();
        }
    }

    /** Sends one JSON request and reads its bounded answer body. */
    static HttpResult httpJson(
        String method,
        String urlString,
        String origin,
        String cookieHeader,
        String jsonBody
    ) {
        return httpJson(method, urlString, origin, cookieHeader, jsonBody, null);
    }

    /** Sends one JSON request with an optional Authorization header and reads its bounded answer. */
    static HttpResult httpJson(
        String method,
        String urlString,
        String origin,
        String cookieHeader,
        String jsonBody,
        String authorization
    ) {
        return httpJson(
            method,
            urlString,
            origin,
            cookieHeader,
            jsonBody,
            authorization,
            MAX_JSON_BYTES
        );
    }

    /** Sends one JSON request and returns only the status code. */
    static int httpJsonStatus(
        String method,
        String urlString,
        String origin,
        String cookieHeader,
        String jsonBody
    ) {
        return httpJson(
            method,
            urlString,
            origin,
            cookieHeader,
            jsonBody,
            null,
            MAX_RESPONSE_BYTES
        ).status;
    }

    private static HttpResult httpJson(
        String method,
        String urlString,
        String origin,
        String cookieHeader,
        String jsonBody,
        String authorization,
        int maxBytes
    ) {
        HttpURLConnection conn = null;
        try {
            byte[] payload = jsonBody.getBytes(StandardCharsets.UTF_8);
            conn = (HttpURLConnection) new URL(urlString).openConnection();
            conn.setRequestMethod(method);
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(NETWORK_TIMEOUT_MS);
            conn.setReadTimeout(NETWORK_TIMEOUT_MS);
            conn.setRequestProperty("Accept", "application/json");
            conn.setRequestProperty("Content-Type", "application/json");
            if (origin != null) conn.setRequestProperty("Origin", origin);
            if (cookieHeader != null) conn.setRequestProperty("Cookie", cookieHeader);
            if (authorization != null && !authorization.isEmpty()) {
                conn.setRequestProperty("Authorization", authorization);
            }
            conn.setDoOutput(true);
            conn.setFixedLengthStreamingMode(payload.length);
            try (OutputStream out = conn.getOutputStream()) {
                out.write(payload);
            }
            int status = conn.getResponseCode();
            if (status < 200 || status >= 300) return new HttpResult(status, null);
            try (InputStream in = conn.getInputStream()) {
                return new HttpResult(status, readBounded(in, maxBytes));
            }
        } catch (IOException | RuntimeException ignored) {
            return new HttpResult(-1, null);
        } finally {
            if (conn != null) conn.disconnect();
        }
    }

    private static String readBounded(InputStream input, int maxBytes) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[4096];
        int total = 0;
        int read;
        while ((read = input.read(buffer)) != -1) {
            total += read;
            if (total > maxBytes) return null;
            out.write(buffer, 0, read);
        }
        return new String(out.toByteArray(), StandardCharsets.UTF_8);
    }

    private static final class HostTransport implements Transport {
        private final String origin;
        private final String cookies;

        HostTransport(String origin, String cookies) {
            this.origin = origin;
            this.cookies = cookies;
        }

        @Override
        public String cookieHeader() {
            return cookies;
        }

        @Override
        public HttpResult get(String path) {
            return httpGet(origin + path, null, cookies);
        }

        @Override
        public int json(String method, String path, String body) {
            return httpJsonStatus(method, origin + path, origin, cookies, body);
        }
    }

    private static final class BridgeTransport implements Transport {
        private final BridgeInfo bridge;
        private final String cookies;

        BridgeTransport(BridgeInfo bridge, String cookies) {
            this.bridge = bridge;
            this.cookies = cookies;
        }

        @Override
        public String cookieHeader() {
            return cookies;
        }

        @Override
        public HttpResult get(String path) throws IOException {
            try (BridgeHttp.Response response = BridgeHttp.get(
                bridge,
                cookies,
                path,
                null,
                BridgeHttp.loopbackOpener(),
                NETWORK_TIMEOUT_MS
            )) {
                String body = response.ok() ? readBounded(response.body(), MAX_RESPONSE_BYTES) : null;
                return new HttpResult(response.status, body);
            }
        }

        @Override
        public int json(String method, String path, String body) throws IOException {
            try (BridgeHttp.Response response = BridgeHttp.request(
                bridge,
                cookies,
                method,
                path,
                bridge.url(),
                "application/json",
                body.getBytes(StandardCharsets.UTF_8),
                null,
                BridgeHttp.loopbackOpener(),
                NETWORK_TIMEOUT_MS
            )) {
                return response.status;
            }
        }
    }
}
