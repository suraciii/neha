package ai.neha.android;

import android.app.BroadcastOptions;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.os.Build;
import android.webkit.CookieManager;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.HashMap;
import java.util.Iterator;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Per-Space UnifiedPush registration and subscription lifecycle glue.
 *
 * <p>Cryptographic decryption, payload parsing, endpoint validation, and copy
 * rules live in {@link WebPushCrypto}, {@link PushPayload}, and
 * {@link PushNotifications}. This class keeps only Android's preferences,
 * distributor discovery, and HTTP subscription calls.
 */
final class UnifiedPushManager {

    private static final String ACTION_DISTRIBUTOR_REGISTER =
        "org.unifiedpush.android.distributor.REGISTER";
    private static final String ACTION_DISTRIBUTOR_UNREGISTER =
        "org.unifiedpush.android.distributor.UNREGISTER";
    private static final String FEATURE_BYTES_MESSAGE =
        "org.unifiedpush.android.distributor.feature.BYTES_MESSAGE";

    private static final String PREFS_FILE = "neha.unifiedpush";
    private static final String KEY_RECORDS = "records";
    private static final String KEY_DEFAULT_DISTRIBUTOR = "default_distributor";
    private static final String[] SECRET_FIELDS = {"token", "privateKey", "auth"};

    private static final int NETWORK_TIMEOUT_MS = 8000;
    private static final int MAX_RESPONSE_BYTES = 16 * 1024;
    private static final Object LOCK = new Object();
    private static final Set<String> SYNC_IN_FLIGHT = ConcurrentHashMap.newKeySet();

    private static volatile Runnable changeListener;

    private UnifiedPushManager() {}

    static final class Distributor {
        final String packageName;
        final String label;

        Distributor(String packageName, String label) {
            this.packageName = packageName;
            this.label = label;
        }
    }

    static final class SpacePushState {
        final String origin;
        final boolean enabled;
        final String status;
        final String distributor;

        SpacePushState(String origin, boolean enabled, String status, String distributor) {
            this.origin = origin;
            this.enabled = enabled;
            this.status = status;
            this.distributor = distributor;
        }
    }

    /** The authenticated HTTP path to one Space, either HTTPS or its foreground local bridge. */
    interface Transport {
        String cookieHeader();

        HttpResult get(String path) throws IOException;

        int json(String method, String path, String body) throws IOException;
    }

    private static final class Record {
        final String origin;
        boolean enabled;
        String status;
        String distributor;
        String token;
        String p256dh;
        String privateKey;
        String auth;
        String endpoint;
        String sessionFingerprint;

        Record(String origin) {
            this.origin = origin;
            this.status = "off";
        }
    }

    static void setChangeListener(Runnable listener) {
        changeListener = listener;
    }

    private static void notifyChanged() {
        Runnable listener = changeListener;
        if (listener != null) {
            try {
                listener.run();
            } catch (RuntimeException ignored) {
                // Listener may be detaching during activity teardown.
            }
        }
    }

    /** Returns every installed UnifiedPush distributor on this device. */
    static List<Distributor> listDistributors(Context context) {
        PackageManager pm = context.getPackageManager();
        if (pm == null) return Collections.emptyList();
        Intent query = new Intent(ACTION_DISTRIBUTOR_REGISTER);
        List<ResolveInfo> resolved = pm.queryBroadcastReceivers(query, 0);
        if (resolved == null || resolved.isEmpty()) return Collections.emptyList();
        Map<String, Distributor> byPackage = new HashMap<>();
        String self = context.getPackageName();
        for (ResolveInfo info : resolved) {
            if (info == null || info.activityInfo == null) continue;
            String pkg = info.activityInfo.packageName;
            if (pkg == null || pkg.isEmpty() || pkg.equals(self)) continue;
            if (byPackage.containsKey(pkg)) continue;
            CharSequence rawLabel = info.loadLabel(pm);
            String label = rawLabel == null ? pkg : rawLabel.toString().trim();
            if (label.isEmpty()) label = pkg;
            byPackage.put(pkg, new Distributor(pkg, label));
        }
        List<Distributor> list = new ArrayList<>(byPackage.values());
        Collections.sort(list, Comparator.comparing(d -> d.label.toLowerCase(Locale.ROOT)));
        return list;
    }

    static String defaultDistributor(Context context, List<Distributor> installed) {
        if (installed.isEmpty()) return null;
        String saved;
        synchronized (LOCK) {
            saved = prefs(context).getString(KEY_DEFAULT_DISTRIBUTOR, null);
        }
        if (saved != null) {
            for (Distributor d : installed) {
                if (saved.equals(d.packageName)) return saved;
            }
        }
        return installed.get(0).packageName;
    }

    static boolean setDefaultDistributor(Context context, String distributorPkg) {
        List<Distributor> installed = listDistributors(context);
        boolean valid = false;
        for (Distributor d : installed) {
            if (d.packageName.equals(distributorPkg)) {
                valid = true;
                break;
            }
        }
        if (!valid) return false;
        synchronized (LOCK) {
            prefs(context).edit().putString(KEY_DEFAULT_DISTRIBUTOR, distributorPkg).apply();
        }
        notifyChanged();
        return true;
    }

    /** Whether this device has any local UnifiedPush record for the Space. */
    static boolean hasRecord(Context context, String origin) {
        if (context == null || origin == null) return false;
        try {
            String normalized = SpaceAddress.parse(origin).origin();
            synchronized (LOCK) {
                Map<String, Record> records = loadRecords(context);
                return records != null && records.containsKey(normalized);
            }
        } catch (IllegalArgumentException invalid) {
            return false;
        }
    }

    /** Returns current push state for each saved Space origin. */
    static List<SpacePushState> statesForSpaces(Context context, List<String> origins) {
        Map<String, Record> records;
        synchronized (LOCK) {
            records = loadRecords(context);
        }
        if (records == null) records = Collections.emptyMap();
        List<SpacePushState> result = new ArrayList<>(origins.size());
        for (String origin : origins) {
            Record record = records.get(origin);
            if (record == null || !record.enabled) {
                result.add(new SpacePushState(origin, false, "off", null));
            } else {
                result.add(
                    new SpacePushState(
                        origin,
                        true,
                        record.status == null ? "registering" : record.status,
                        record.distributor
                    )
                );
            }
        }
        return result;
    }

    /**
     * Enables UnifiedPush for {@code origin} via {@code distributorPkg}.
     *
     * <p>Runs network I/O (`GET /api/push` for VAPID key) and must be called
     * off the main thread. Throws {@link IllegalStateException} with a localized
     * message if registration cannot start.
     */
    static void enable(Context context, String origin, String distributorPkg) {
        enable(context, origin, distributorPkg, null);
    }

    /** Enables push, using a short-lived bridge transport for a direct Space. */
    static void enable(Context context, String origin, String distributorPkg, Transport directTransport) {
        String normalizedOrigin = SpaceAddress.parse(origin).origin();
        List<Distributor> installed = listDistributors(context);
        String chosen = distributorPkg;
        if (chosen == null || chosen.isEmpty()) {
            chosen = defaultDistributor(context, installed);
        }
        boolean found = false;
        for (Distributor d : installed) {
            if (d.packageName.equals(chosen)) {
                found = true;
                break;
            }
        }
        if (!found || chosen == null) {
            throw new IllegalStateException(
                context.getString(R.string.error_push_distributor_required)
            );
        }

        Transport transport = transport(context, normalizedOrigin, directTransport);
        if (transport == null) {
            throw new IllegalStateException(
                context.getString(R.string.error_push_signin_required)
            );
        }
        String cookieHeader = transport.cookieHeader();
        HttpResult statusResp;
        try {
            statusResp = transport.get(Endpoints.Space.PUSH);
        } catch (IOException | RuntimeException failed) {
            throw new IllegalStateException(context.getString(R.string.error_push_unavailable));
        }
        if (statusResp.status == 401 || statusResp.status == 403) {
            throw new IllegalStateException(
                context.getString(R.string.error_push_signin_required)
            );
        }
        String vapidKey = (statusResp.status >= 200 && statusResp.status < 300)
            ? PushPayload.parseVapidKey(statusResp.body)
            : null;
        if (vapidKey == null) {
            throw new IllegalStateException(context.getString(R.string.error_push_unavailable));
        }

        String previousDistributor = null;
        String previousToken = null;
        String previousEndpoint = null;
        String token = WebPushCrypto.randomToken();
        WebPushCrypto.KeyMaterial keys;
        try {
            keys = WebPushCrypto.generateKeys();
        } catch (GeneralSecurityException ex) {
            throw new IllegalStateException(context.getString(R.string.error_push_unavailable));
        }

        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            if (records == null) {
                throw unavailableFailure(context);
            }
            Record existing = records.get(normalizedOrigin);
            if (existing != null) {
                previousDistributor = existing.distributor;
                previousToken = existing.token;
                previousEndpoint = existing.endpoint;
            }
            Record next = new Record(normalizedOrigin);
            next.enabled = true;
            next.status = "registering";
            next.distributor = chosen;
            next.token = token;
            next.p256dh = keys.p256dh();
            next.privateKey = keys.privateKey();
            next.auth = keys.auth();
            next.endpoint = null;
            next.sessionFingerprint = null;
            records.put(normalizedOrigin, next);
            if (!saveRecords(context, records)) {
                throw unavailableFailure(context);
            }
            prefs(context).edit().putString(KEY_DEFAULT_DISTRIBUTOR, chosen).apply();
        }

        if (previousEndpoint != null && !previousEndpoint.isEmpty()) {
            try {
                transport.json(
                    "DELETE",
                    Endpoints.Space.PUSH_SUBSCRIPTIONS,
                    PushPayload.buildUnsubscribeBody(previousEndpoint)
                );
            } catch (IOException | RuntimeException ignored) {
                // The replacement registration still proceeds; the old one expires on the Space.
            }
        }
        if (previousDistributor != null && previousToken != null && !previousToken.isEmpty()) {
            sendUnregister(context, previousDistributor, previousToken);
        }

        sendRegister(context, chosen, token, vapidKey);
        notifyChanged();
    }

    private static IllegalStateException unavailableFailure(Context context) {
        return new IllegalStateException(context.getString(R.string.error_push_unavailable));
    }

    /** Disables UnifiedPush for {@code origin} and cleans up Space & distributor state. */
    static void disable(Context context, String origin) {
        cleanupForForget(context, origin);
    }

    /**
     * Best-effort cleanup before {@link NehaSpacePlugin#forget} signs out:
     * sends {@code DELETE /api/push/subscriptions}, sends distributor
     * {@code UNREGISTER}, and wipes local keys.
     */
    static void cleanupForForget(Context context, String origin) {
        cleanupForForget(context, origin, null);
    }

    /** Cleans local push state and, when a foreground bridge is available, the Space subscription. */
    static void cleanupForForget(Context context, String origin, Transport directTransport) {
        if (origin == null) return;
        String normalizedOrigin;
        try {
            normalizedOrigin = SpaceAddress.parse(origin).origin();
        } catch (IllegalArgumentException invalid) {
            return;
        }
        Record removed;
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            if (records == null) return;
            removed = records.remove(normalizedOrigin);
            if (removed != null && !saveRecords(context, records)) return;
        }
        if (removed == null) return;
        if (removed.endpoint != null && !removed.endpoint.isEmpty()) {
            Transport transport = transport(context, normalizedOrigin, directTransport);
            if (transport != null) {
                try {
                    transport.json(
                        "DELETE",
                        Endpoints.Space.PUSH_SUBSCRIPTIONS,
                        PushPayload.buildUnsubscribeBody(removed.endpoint)
                    );
                } catch (IOException | RuntimeException ignored) {
                    // Local removal and distributor unregistration still finish.
                }
            }
        }
        if (removed.distributor != null && removed.token != null && !removed.token.isEmpty()) {
            sendUnregister(context, removed.distributor, removed.token);
        }
        notifyChanged();
    }

    /**
     * Silently re-POSTs the UnifiedPush subscription if the Space's session
     * cookie changed (for example after re-login or session rotation).
     */
    static void syncSessionIfNeeded(Context context, String origin) {
        syncSessionIfNeeded(context, origin, null);
    }

    /** Re-POSTs a saved subscription, using the direct Space's foreground bridge when supplied. */
    static void syncSessionIfNeeded(Context context, String origin, Transport directTransport) {
        if (context == null || origin == null) return;
        String normalizedOrigin;
        try {
            normalizedOrigin = SpaceAddress.parse(origin).origin();
        } catch (IllegalArgumentException invalid) {
            return;
        }
        Record snapshot;
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            if (records == null) return;
            Record record = records.get(normalizedOrigin);
            if (
                record == null
                    || !record.enabled
                    || record.endpoint == null
                    || record.endpoint.isEmpty()
            ) {
                return;
            }
            snapshot = copyOf(record);
        }
        Transport transport = transport(context, normalizedOrigin, directTransport);
        if (transport == null) return;
        String cookies = transport.cookieHeader();
        if (cookies == null) return;
        String fingerprint = WebPushCrypto.sha256Hex(cookies);
        if (fingerprint.equals(snapshot.sessionFingerprint) && "active".equals(snapshot.status)) {
            return;
        }
        Context appContext = context.getApplicationContext();
        if (!SYNC_IN_FLIGHT.add(normalizedOrigin)) return;
        try {
            new Thread(
                () -> {
                    try {
                        boolean ok;
                        try {
                            int status = transport.json(
                                "POST",
                                Endpoints.Space.PUSH_SUBSCRIPTIONS,
                                PushPayload.buildSubscribeBody(
                                    snapshot.endpoint,
                                    snapshot.p256dh,
                                    snapshot.auth
                                )
                            );
                            ok = status >= 200 && status < 300;
                        } catch (IOException | RuntimeException failed) {
                            return;
                        }
                        if (!ok) return;
                        synchronized (LOCK) {
                            Map<String, Record> records = loadRecords(appContext);
                            if (records == null) return;
                            Record current = records.get(normalizedOrigin);
                            if (
                                current != null
                                    && snapshot.token != null
                                    && snapshot.token.equals(current.token)
                            ) {
                                current.status = "active";
                                current.sessionFingerprint = fingerprint;
                                if (!saveRecords(appContext, records)) return;
                            }
                        }
                        notifyChanged();
                    } finally {
                        SYNC_IN_FLIGHT.remove(normalizedOrigin);
                    }
                },
                "neha-push-sync"
            ).start();
        } catch (RuntimeException | Error failed) {
            SYNC_IN_FLIGHT.remove(normalizedOrigin);
            throw failed;
        }
    }

    static void onNewEndpoint(Context context, String token, String endpoint) {
        Record matched = null;
        boolean invalidEndpoint = false;
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            if (records == null) return;
            matched = findByToken(records, token);
            if (matched == null || !matched.enabled) return;
            if (!PushPayload.isValidPushEndpoint(endpoint)) {
                matched.status = "failed";
                if (!saveRecords(context, records)) return;
                invalidEndpoint = true;
            } else {
                matched.endpoint = endpoint;
                if (!saveRecords(context, records)) return;
                matched = copyOf(matched);
            }
        }
        if (invalidEndpoint) {
            notifyChanged();
            return;
        }

        if (new SpaceStore(context).spaces().isDirect(matched.origin)) {
            synchronized (LOCK) {
                Map<String, Record> records = loadRecords(context);
                if (records == null) return;
                Record current = findByToken(records, token);
                if (current != null && current.enabled) {
                    current.endpoint = endpoint;
                    current.status = DirectPushState.afterEndpoint(true, false)
                        .name()
                        .toLowerCase(Locale.ROOT);
                    current.sessionFingerprint = null;
                    if (!saveRecords(context, records)) return;
                }
            }
            notifyChanged();
            return;
        }

        String cookies = authCookiesFor(matched.origin);
        boolean subscribed = cookies != null
            && subscribeOnSpace(matched.origin, endpoint, matched.p256dh, matched.auth, cookies);
        String fingerprint = subscribed ? WebPushCrypto.sha256Hex(cookies) : null;

        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            if (records == null) return;
            Record current = findByToken(records, token);
            if (current != null && current.enabled) {
                current.endpoint = endpoint;
                current.status = DirectPushState.afterEndpoint(false, subscribed)
                    .name()
                    .toLowerCase(Locale.ROOT);
                current.sessionFingerprint = fingerprint;
                if (!saveRecords(context, records)) return;
            }
        }
        notifyChanged();
    }

    static void onMessage(Context context, String token, byte[] ciphertext) {
        if (ciphertext == null || ciphertext.length == 0) return;
        Record matched;
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            if (records == null) return;
            Record record = findByToken(records, token);
            if (record == null || !record.enabled) return;
            matched = copyOf(record);
        }
        PushNotifications.deliver(
            context,
            matched.origin,
            matched.privateKey,
            matched.p256dh,
            matched.auth,
            ciphertext
        );
    }

    static void onUnregistered(Context context, String token) {
        Record removed;
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            if (records == null) return;
            Record matched = findByToken(records, token);
            if (matched == null) return;
            removed = copyOf(matched);
            records.remove(matched.origin);
            if (!saveRecords(context, records)) return;
        }
        if (removed.endpoint != null && !removed.endpoint.isEmpty()) {
            String cookies = authCookiesFor(removed.origin);
            if (cookies != null) {
                unsubscribeOnSpace(removed.origin, removed.endpoint, cookies);
            }
        }
        notifyChanged();
    }

    static void onRegistrationFailed(Context context, String token) {
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            if (records == null) return;
            Record matched = findByToken(records, token);
            if (matched == null) return;
            matched.status = "failed";
            if (!saveRecords(context, records)) return;
        }
        notifyChanged();
    }

    private static void sendRegister(
        Context context,
        String distributorPkg,
        String token,
        String vapidKey
    ) {
        Intent intent = new Intent(ACTION_DISTRIBUTOR_REGISTER);
        intent.setPackage(distributorPkg);
        intent.putExtra("token", token);
        intent.putExtra("application", context.getPackageName());
        // Keep "messenger" for UnifiedPush AND_2 compatibility and also attach
        // "pi" for AND_3 distributors.
        intent.putExtra(
            "messenger",
            PendingIntent.getBroadcast(context, 0, new Intent(), PendingIntent.FLAG_IMMUTABLE)
        );
        intent.putExtra(
            "pi",
            PendingIntent.getBroadcast(
                context,
                1,
                new Intent().setPackage("org.unifiedpush.dummy_app"),
                PendingIntent.FLAG_IMMUTABLE
            )
        );
        intent.putExtra("vapid", vapidKey);
        ArrayList<String> features = new ArrayList<>();
        features.add(FEATURE_BYTES_MESSAGE);
        intent.putStringArrayListExtra("features", features);
        sendDistributorBroadcast(context, intent);
    }

    private static void sendUnregister(Context context, String distributorPkg, String token) {
        Intent intent = new Intent(ACTION_DISTRIBUTOR_UNREGISTER);
        intent.setPackage(distributorPkg);
        intent.putExtra("token", token);
        sendDistributorBroadcast(context, intent);
    }

    private static void sendDistributorBroadcast(Context context, Intent intent) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            context.sendBroadcast(
                intent,
                null,
                BroadcastOptions.makeBasic().setShareIdentityEnabled(true).toBundle()
            );
        } else {
            context.sendBroadcast(intent);
        }
    }

    private static boolean subscribeOnSpace(
        String origin,
        String endpoint,
        String p256dh,
        String auth,
        String cookieHeader
    ) {
        String body = PushPayload.buildSubscribeBody(endpoint, p256dh, auth);
        int status = httpJson("POST", origin + Endpoints.Space.PUSH_SUBSCRIPTIONS, origin, cookieHeader, body);
        return status >= 200 && status < 300;
    }

    private static void unsubscribeOnSpace(String origin, String endpoint, String cookieHeader) {
        String body = PushPayload.buildUnsubscribeBody(endpoint);
        httpJson("DELETE", origin + Endpoints.Space.PUSH_SUBSCRIPTIONS, origin, cookieHeader, body);
    }

    /** A transport for one short-lived direct bridge; its cookie never leaves the shell. */
    static Transport bridgeTransport(BridgeInfo bridge, String cookieHeader) {
        if (bridge == null || cookieHeader == null) return null;
        return new BridgeTransport(bridge, cookieHeader);
    }

    private static Transport transport(Context context, String origin, Transport directTransport) {
        if (directTransport != null) return directTransport;
        if (new SpaceStore(context).spaces().isDirect(origin)) return null;
        String cookies = authCookiesFor(origin);
        return cookies == null ? null : new HostTransport(origin, cookies);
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
            return httpGet(origin + path, cookies);
        }

        @Override
        public int json(String method, String path, String body) {
            return httpJson(method, origin + path, origin, cookies, body);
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

    static final class HttpResult {
        final int status;
        final String body;

        HttpResult(int status, String body) {
            this.status = status;
            this.body = body;
        }
    }

    private static HttpResult httpGet(String urlString, String cookieHeader) {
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
            if (status < 200 || status >= 300) return new HttpResult(status, null);
            try (InputStream in = conn.getInputStream()) {
                return new HttpResult(status, readBounded(in, MAX_RESPONSE_BYTES));
            }
        } catch (IOException | RuntimeException ignored) {
            return new HttpResult(-1, null);
        } finally {
            if (conn != null) conn.disconnect();
        }
    }

    private static int httpJson(
        String method,
        String urlString,
        String origin,
        String cookieHeader,
        String jsonBody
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
            conn.setRequestProperty("Origin", origin);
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

    private static String readBounded(InputStream input, int maxBytes) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[2048];
        int total = 0;
        int read;
        while ((read = input.read(buffer)) != -1) {
            total += read;
            if (total > maxBytes) return null;
            out.write(buffer, 0, read);
        }
        return new String(out.toByteArray(), StandardCharsets.UTF_8);
    }

    private static Record findByToken(Map<String, Record> records, String token) {
        if (token == null || token.isEmpty()) return null;
        for (Record record : records.values()) {
            if (token.equals(record.token)) return record;
        }
        return null;
    }

    private static Record copyOf(Record source) {
        Record copy = new Record(source.origin);
        copy.enabled = source.enabled;
        copy.status = source.status;
        copy.distributor = source.distributor;
        copy.token = source.token;
        copy.p256dh = source.p256dh;
        copy.privateKey = source.privateKey;
        copy.auth = source.auth;
        copy.endpoint = source.endpoint;
        copy.sessionFingerprint = source.sessionFingerprint;
        return copy;
    }

    private static SharedPreferences prefs(Context context) {
        return context.getSharedPreferences(PREFS_FILE, Context.MODE_PRIVATE);
    }

    /**
     * Loads and decrypts records. Returns {@code null} while the key store is
     * temporarily unavailable so callers leave all stored state untouched.
     * Callers must hold {@link #LOCK}.
     */
    private static Map<String, Record> loadRecords(Context context) {
        Map<String, Record> result = new HashMap<>();
        String raw = prefs(context).getString(KEY_RECORDS, null);
        if (raw == null || raw.isEmpty()) return result;
        boolean rewrite = false;
        try {
            JSONObject root = new JSONObject(raw);
            Iterator<String> keys = root.keys();
            while (keys.hasNext()) {
                String origin = keys.next();
                JSONObject item = root.optJSONObject(origin);
                if (item == null) continue;
                Record record = new Record(origin);
                record.enabled = item.optBoolean("enabled", false);
                record.status = item.optString("status", "off");
                record.distributor = optNonEmpty(item, "distributor");
                record.p256dh = optNonEmpty(item, "p256dh");
                record.endpoint = optNonEmpty(item, "endpoint");
                record.sessionFingerprint = optNonEmpty(item, "sessionFingerprint");
                PushSecretStore.Decoded decoded = PushSecretKey.decode(
                    storedSecretFields(item)
                );
                if (decoded.unavailable) return null;
                if (decoded.unreadable) {
                    rewrite = true;
                    if (!record.enabled) continue;
                    // Fail closed: the registration cannot decrypt its keys, so
                    // clear it and leave the failure visible until re-enabled.
                    record.status = "failed";
                    record.p256dh = null;
                    record.endpoint = null;
                    record.sessionFingerprint = null;
                } else {
                    record.token = decoded.values.get("token");
                    record.privateKey = decoded.values.get("privateKey");
                    record.auth = decoded.values.get("auth");
                    rewrite |= decoded.needsMigration;
                }
                result.put(origin, record);
            }
        } catch (JSONException ignored) {
            // Unparseable storage is not empty storage; keep the raw value untouched.
            return null;
        }
        if (rewrite) {
            // Best effort: if encryption is temporarily unavailable the legacy or
            // unreadable stored value stays untouched for the next read.
            saveRecords(context, result);
        }
        return result;
    }

    private static Map<String, String> storedSecretFields(JSONObject item) {
        Map<String, String> fields = new HashMap<>();
        for (String field : SECRET_FIELDS) {
            fields.put(field, optNonEmpty(item, field));
        }
        return fields;
    }

    private static Map<String, String> plainSecretFields(Record record) {
        Map<String, String> fields = new HashMap<>();
        fields.put("token", record.token);
        fields.put("privateKey", record.privateKey);
        fields.put("auth", record.auth);
        return fields;
    }

    /**
     * Encrypts and stores the records. Returns {@code false} without writing
     * anything when encryption is temporarily unavailable; callers must not
     * report the change as saved. Callers must hold {@link #LOCK}.
     */
    private static boolean saveRecords(Context context, Map<String, Record> records) {
        JSONObject root = new JSONObject();
        try {
            for (Map.Entry<String, Record> entry : records.entrySet()) {
                Record r = entry.getValue();
                JSONObject item = new JSONObject();
                item.put("enabled", r.enabled);
                item.put("status", r.status == null ? "off" : r.status);
                if (r.distributor != null) item.put("distributor", r.distributor);
                if (r.p256dh != null) item.put("p256dh", r.p256dh);
                Map<String, String> encrypted = PushSecretKey.protect(
                    plainSecretFields(r)
                );
                if (encrypted == null) return false;
                for (Map.Entry<String, String> secret : encrypted.entrySet()) {
                    item.put(secret.getKey(), secret.getValue());
                }
                if (r.endpoint != null) item.put("endpoint", r.endpoint);
                if (r.sessionFingerprint != null) {
                    item.put("sessionFingerprint", r.sessionFingerprint);
                }
                root.put(entry.getKey(), item);
            }
        } catch (JSONException ignored) {
            return false;
        }
        prefs(context).edit().putString(KEY_RECORDS, root.toString()).apply();
        return true;
    }

    private static String optNonEmpty(JSONObject obj, String key) {
        String val = obj.optString(key, "");
        return val.isEmpty() ? null : val;
    }

}
