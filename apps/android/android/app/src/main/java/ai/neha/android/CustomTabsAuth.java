package ai.neha.android;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.webkit.CookieManager;
import androidx.browser.customtabs.CustomTabsIntent;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;

/**
 * Chrome Custom Tabs OIDC handoff using {@code /api/host/connect/start} and
 * {@code /api/host/connect/<device>/poll}.
 *
 * <p>Keeps {@code __Secure-neha_connect} strictly in memory (never in WebView's
 * {@link CookieManager}), sends no {@code Origin} header on start/poll, and
 * writes only validated Host Session cookies on approval.
 */
final class CustomTabsAuth {

    private static final int NETWORK_TIMEOUT_MS = 8000;
    private static final int MAX_RESPONSE_BYTES = 64 * 1024;

    private final MainActivity activity;
    private final Object lock = new Object();
    private int generation;
    private PendingSession active;
    private volatile Runnable endedListener;

    void setEndedListener(Runnable listener) {
        endedListener = listener;
    }

    private void notifyEnded() {
        Runnable listener = endedListener;
        if (listener == null) return;
        activity.runOnUiThread(() -> {
            if (!activity.isFinishing() && !activity.isDestroyed()) {
                try {
                    listener.run();
                } catch (RuntimeException ignored) {
                    // Bridge may be tearing down.
                }
            }
        });
    }

    private static final class PendingSession {
        final int generation;
        final String rootOrigin;
        final String targetUrl;
        final boolean reloadRootOverlay;
        final String device;
        final int intervalMs;
        final long deadlineMs;
        final Object pollWake = new Object();
        volatile String connectCookie;
        volatile boolean cancelled;
        volatile boolean wakeNow;

        PendingSession(
            int generation,
            String rootOrigin,
            String targetUrl,
            boolean reloadRootOverlay,
            String device,
            int intervalMs,
            long deadlineMs,
            String connectCookie
        ) {
            this.generation = generation;
            this.rootOrigin = rootOrigin;
            this.targetUrl = targetUrl;
            this.reloadRootOverlay = reloadRootOverlay;
            this.device = device;
            this.intervalMs = intervalMs;
            this.deadlineMs = deadlineMs;
            this.connectCookie = connectCookie;
        }

        void cancel() {
            cancelled = true;
            connectCookie = null;
            synchronized (pollWake) {
                wakeNow = true;
                pollWake.notifyAll();
            }
        }

        void poke() {
            synchronized (pollWake) {
                wakeNow = true;
                pollWake.notifyAll();
            }
        }
    }

    CustomTabsAuth(MainActivity activity) {
        this.activity = activity;
    }

    /** Cancels any pending Custom Tabs sign-in and clears its in-memory connect secret. */
    void cancel() {
        PendingSession prev;
        synchronized (lock) {
            generation++;
            prev = active;
            active = null;
        }
        if (prev != null) prev.cancel();
    }

    /** Immediately wakes the active poller (called on {@code neha://auth-done} and {@code onResume}). */
    void pokePoll() {
        PendingSession current;
        synchronized (lock) {
            current = active;
        }
        if (current != null && !current.cancelled) {
            current.poke();
        }
    }

    /**
     * Intercepts a same-origin {@code GET <rootOrigin>/api/host/oauth/<provider>/start}
     * navigation and completes sign-in through Chrome Custom Tabs.
     */
    void startOAuth(
        String rootOrigin,
        String provider,
        String targetUrl,
        boolean reloadRootOverlay
    ) {
        String normalizedRoot = SpaceAddress.originOf(rootOrigin);
        if (normalizedRoot == null || provider == null) return;
        int myGen = beginGeneration();
        new Thread(
            () -> {
                String body = OidcHandoff.buildStartRequestBody(null);
                HttpResponse startResp = postJson(
                    normalizedRoot + Endpoints.Host.CONNECT_START,
                    body,
                    null
                );
                if (!isCurrent(myGen)) return;
                if (startResp.status < 200 || startResp.status >= 300 || startResp.body == null) {
                    showErrorOnUi(R.string.oidc_start_failed);
                    notifyEnded();
                    return;
                }
                OidcHandoff.ConnectStart started = OidcHandoff.parseConnectStart(startResp.body);
                String connectCookie = OidcHandoff.extractConnectCookie(startResp.setCookies);
                if (started == null || connectCookie == null) {
                    showErrorOnUi(R.string.oidc_start_failed);
                    notifyEnded();
                    return;
                }
                String browserUrl = OidcHandoff.buildOAuthBrowserUrl(
                    normalizedRoot,
                    provider,
                    started.code()
                );
                if (browserUrl == null) {
                    showErrorOnUi(R.string.oidc_start_failed);
                    notifyEnded();
                    return;
                }
                launchAndPoll(
                    myGen,
                    normalizedRoot,
                    targetUrl,
                    reloadRootOverlay,
                    started,
                    connectCookie,
                    browserUrl
                );
            },
            "neha-oidc-start"
        ).start();
    }

    /**
     * Checks an unauthenticated {@code /space-invite#<token>} entry; when the
     * deployment advertises {@code external_providers}, completes join + sign-in
     * in Chrome Custom Tabs, otherwise runs {@code fallbackToWebView}.
     */
    void maybeStartInvite(String inviteUrl, Runnable fallbackToWebView) {
        String token = OidcHandoff.extractSpaceInviteToken(inviteUrl);
        if (token == null) {
            activity.runOnUiThread(fallbackToWebView);
            return;
        }
        String origin = SpaceAddress.originOf(inviteUrl);
        if (origin == null) {
            activity.runOnUiThread(fallbackToWebView);
            return;
        }
        int myGen = beginGeneration();
        new Thread(
            () -> {
                SpaceBootstrap bootstrap = NehaSpacePlugin.fetchBootstrap(origin);
                if (!isCurrent(myGen)) return;
                String root = (bootstrap != null && bootstrap.isSubdomain() && bootstrap.rootOrigin() != null)
                    ? bootstrap.rootOrigin()
                    : origin;
                String existingHostCookies = hostCookiesFor(root);
                HttpResponse configResp = getJson(root + Endpoints.Host.CONFIG, existingHostCookies);
                if (!isCurrent(myGen)) return;
                if (
                    configResp.status < 200
                        || configResp.status >= 300
                        || !OidcHandoff.shouldUseCustomTabsForInvite(configResp.body)
                ) {
                    activity.runOnUiThread(fallbackToWebView);
                    return;
                }
                String addressMode = OidcHandoff.extractAddressModeFromConfig(configResp.body);
                String lookupBody = "{\"token\":" + quoteJson(token) + "}";
                HttpResponse lookupResp = postJson(
                    root + Endpoints.Host.SPACE_INVITATIONS_LOOKUP,
                    lookupBody,
                    null
                );
                if (!isCurrent(myGen)) return;
                String resolvedTarget = (lookupResp.status >= 200 && lookupResp.status < 300)
                    ? OidcHandoff.resolveInvitationTarget(root, addressMode, lookupResp.body)
                    : null;
                if (resolvedTarget == null) {
                    activity.runOnUiThread(fallbackToWebView);
                    return;
                }
                HttpResponse startResp = postJson(
                    root + Endpoints.Host.CONNECT_START,
                    OidcHandoff.buildStartRequestBody(token),
                    null
                );
                if (!isCurrent(myGen)) return;
                if (startResp.status < 200 || startResp.status >= 300 || startResp.body == null) {
                    activity.runOnUiThread(fallbackToWebView);
                    return;
                }
                OidcHandoff.ConnectStart started = OidcHandoff.parseConnectStart(startResp.body);
                String connectCookie = OidcHandoff.extractConnectCookie(startResp.setCookies);
                String browserUrl = started == null
                    ? null
                    : OidcHandoff.buildInviteBrowserUrl(root, started.code(), token);
                if (started == null || connectCookie == null || browserUrl == null) {
                    activity.runOnUiThread(fallbackToWebView);
                    return;
                }
                launchAndPoll(
                    myGen,
                    root,
                    resolvedTarget,
                    false,
                    started,
                    connectCookie,
                    browserUrl
                );
            },
            "neha-oidc-invite"
        ).start();
    }

    private void launchAndPoll(
        int myGen,
        String rootOrigin,
        String targetUrl,
        boolean reloadRootOverlay,
        OidcHandoff.ConnectStart started,
        String connectCookie,
        String browserUrl
    ) {
        long deadlineMs = System.currentTimeMillis() + started.expiresInSecs() * 1000L;
        PendingSession session = new PendingSession(
            myGen,
            rootOrigin,
            targetUrl,
            reloadRootOverlay,
            started.device(),
            started.intervalMs(),
            deadlineMs,
            connectCookie
        );
        synchronized (lock) {
            if (myGen != generation) {
                session.cancel();
                return;
            }
            active = session;
        }

        activity.runOnUiThread(() -> {
            if (session.cancelled || activity.isFinishing() || activity.isDestroyed()) {
                session.cancel();
                return;
            }
            if (!openCustomTabOrBrowser(browserUrl)) {
                cancelSession(session);
                activity.showErrorNotice(R.string.oidc_browser_unavailable);
                notifyEnded();
                return;
            }
            new Thread(() -> pollLoop(session), "neha-oidc-poll").start();
        });
    }

    private boolean openCustomTabOrBrowser(String url) {
        return openCustomTabOrBrowser(activity, url);
    }

    /** Opens {@code url} in Chrome Custom Tabs, falling back to the system browser. */
    static boolean openCustomTabOrBrowser(Activity activity, String url) {
        Uri uri = Uri.parse(url);
        try {
            CustomTabsIntent customTabsIntent = new CustomTabsIntent.Builder()
                .setShowTitle(true)
                .build();
            customTabsIntent.launchUrl(activity, uri);
            return true;
        } catch (ActivityNotFoundException | SecurityException ignored) {
            // Fall through to system default browser.
        }
        try {
            Intent intent = new Intent(Intent.ACTION_VIEW, uri);
            intent.addCategory(Intent.CATEGORY_BROWSABLE);
            activity.startActivity(intent);
            return true;
        } catch (ActivityNotFoundException | SecurityException ignored) {
            return false;
        }
    }

    private void pollLoop(PendingSession session) {
        boolean approved = false;
        try {
            while (!session.cancelled && System.currentTimeMillis() < session.deadlineMs) {
                waitInterval(session);
                if (session.cancelled) return;
                String cookie = session.connectCookie;
                if (cookie == null) return;

                HttpResponse resp = postJson(
                    session.rootOrigin + Endpoints.Host.connectByDevicePoll(session.device),
                    "{}",
                    cookie
                );
                if (session.cancelled) return;

                if (resp.status == 404) {
                    return;
                }
                if (resp.status >= 400 && resp.status < 500 && resp.status != 408 && resp.status != 429) {
                    return;
                }
                if (resp.status < 200 || resp.status >= 300 || resp.body == null) {
                    continue;
                }
                String status = OidcHandoff.parsePollStatus(resp.body);
                if ("denied".equals(status)) {
                    return;
                }
                if ("approved".equals(status)) {
                    approved = true;
                    List<String> hostCookies = OidcHandoff.extractHostSetCookies(resp.setCookies);
                    // Discard the in-memory connect secret immediately.
                    session.connectCookie = null;
                    clearIfActive(session);
                    deliverApprovedSession(session, hostCookies);
                    return;
                }
            }
        } finally {
            boolean wasCancelled = session.cancelled;
            session.cancel();
            clearIfActive(session);
            if (!approved && !wasCancelled) {
                notifyEnded();
            }
        }
    }

    private void deliverApprovedSession(PendingSession session, List<String> hostCookies) {
        activity.runOnUiThread(() -> {
            if (activity.isFinishing() || activity.isDestroyed()) return;
            CookieManager cookies = CookieManager.getInstance();
            for (String setCookie : hostCookies) {
                cookies.setCookie(session.rootOrigin, setCookie);
            }
            cookies.flush();
            activity.onCustomTabsOAuthApproved(
                session.rootOrigin,
                session.targetUrl,
                session.reloadRootOverlay
            );
        });
    }

    private void waitInterval(PendingSession session) {
        synchronized (session.pollWake) {
            if (session.wakeNow) {
                session.wakeNow = false;
                return;
            }
            try {
                session.pollWake.wait(Math.max(OidcHandoff.MIN_POLL_INTERVAL_MS, session.intervalMs));
            } catch (InterruptedException interrupted) {
                Thread.currentThread().interrupt();
            }
            session.wakeNow = false;
        }
    }

    private int beginGeneration() {
        PendingSession prev;
        int next;
        synchronized (lock) {
            next = ++generation;
            prev = active;
            active = null;
        }
        if (prev != null) prev.cancel();
        return next;
    }

    private boolean isCurrent(int gen) {
        synchronized (lock) {
            return gen == generation;
        }
    }

    private void cancelSession(PendingSession session) {
        session.cancel();
        clearIfActive(session);
    }

    private void clearIfActive(PendingSession session) {
        synchronized (lock) {
            if (active == session) active = null;
        }
    }

    private void showErrorOnUi(int messageRes) {
        activity.showErrorNotice(messageRes);
    }

    private static String hostCookiesFor(String origin) {
        try {
            return SpaceBootstrap.hostCookies(CookieManager.getInstance().getCookie(origin));
        } catch (RuntimeException ignored) {
            return null;
        }
    }

    private static String quoteJson(String value) {
        StringBuilder sb = new StringBuilder();
        PushPayload.quoteJson(sb, value);
        return sb.toString();
    }

    private static final class HttpResponse {
        final int status;
        final String body;
        final List<String> setCookies;

        HttpResponse(int status, String body, List<String> setCookies) {
            this.status = status;
            this.body = body;
            this.setCookies = setCookies;
        }
    }

    private static HttpResponse getJson(String urlString, String cookieHeader) {
        HttpURLConnection conn = null;
        try {
            conn = (HttpURLConnection) new URL(urlString).openConnection();
            conn.setRequestMethod("GET");
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(NETWORK_TIMEOUT_MS);
            conn.setReadTimeout(NETWORK_TIMEOUT_MS);
            conn.setRequestProperty("Accept", "application/json");
            if (cookieHeader != null) conn.setRequestProperty("Cookie", cookieHeader);
            int status = conn.getResponseCode();
            List<String> cookies = extractSetCookies(conn);
            if (status < 200 || status >= 300) {
                return new HttpResponse(status, null, cookies);
            }
            try (InputStream in = conn.getInputStream()) {
                return new HttpResponse(status, readBounded(in, MAX_RESPONSE_BYTES), cookies);
            }
        } catch (IOException | RuntimeException ignored) {
            return new HttpResponse(-1, null, Collections.emptyList());
        } finally {
            if (conn != null) conn.disconnect();
        }
    }

    /** Sends JSON POST with NO {@code Origin} header (native shell request). */
    private static HttpResponse postJson(String urlString, String jsonBody, String cookieHeader) {
        HttpURLConnection conn = null;
        try {
            byte[] payload = jsonBody.getBytes(StandardCharsets.UTF_8);
            conn = (HttpURLConnection) new URL(urlString).openConnection();
            conn.setRequestMethod("POST");
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(NETWORK_TIMEOUT_MS);
            conn.setReadTimeout(NETWORK_TIMEOUT_MS);
            conn.setRequestProperty("Accept", "application/json");
            conn.setRequestProperty("Content-Type", "application/json");
            if (cookieHeader != null) conn.setRequestProperty("Cookie", cookieHeader);
            conn.setDoOutput(true);
            conn.setFixedLengthStreamingMode(payload.length);
            try (OutputStream out = conn.getOutputStream()) {
                out.write(payload);
            }
            int status = conn.getResponseCode();
            List<String> cookies = extractSetCookies(conn);
            if (status < 200 || status >= 300) {
                return new HttpResponse(status, null, cookies);
            }
            try (InputStream in = conn.getInputStream()) {
                return new HttpResponse(status, readBounded(in, MAX_RESPONSE_BYTES), cookies);
            }
        } catch (IOException | RuntimeException ignored) {
            return new HttpResponse(-1, null, Collections.emptyList());
        } finally {
            if (conn != null) conn.disconnect();
        }
    }

    private static List<String> extractSetCookies(HttpURLConnection conn) {
        List<String> result = new ArrayList<>();
        Map<String, List<String>> headers = conn.getHeaderFields();
        if (headers == null) return result;
        for (Map.Entry<String, List<String>> entry : headers.entrySet()) {
            String key = entry.getKey();
            if (key != null && key.equalsIgnoreCase("Set-Cookie") && entry.getValue() != null) {
                result.addAll(entry.getValue());
            }
        }
        return result;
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
}
