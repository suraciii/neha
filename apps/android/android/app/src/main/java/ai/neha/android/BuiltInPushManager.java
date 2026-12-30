package ai.neha.android;

import android.content.Context;
import android.content.SharedPreferences;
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
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Per-Space built-in Push Relay transport.
 *
 * <p>The phone creates one capability channel on the Space's deployment relay,
 * subscribes the Space to that channel's {@code push_url}, then receives
 * encrypted aes128gcm payloads over one multiplexed SSE stream (or periodic
 * WorkManager polls in battery-saving mode). Decryption and notification
 * display are shared with UnifiedPush in {@link PushNotifications}; protocol
 * parsing and batching live in {@link PushRelayProtocol}.
 */
final class BuiltInPushManager {

    static final String STATUS_ACTIVE = "active";
    static final String STATUS_REGISTERING = "registering";
    static final String STATUS_FAILED = "failed";
    static final String STATUS_SIGNIN = "signin_required";
    static final String STATUS_RECONNECT = "reconnect_required";
    static final String TRANSPORT_BUILTIN = "builtin";

    private static final String PREFS_FILE = "neha.builtinpush";
    private static final String KEY_RECORDS = "records";
    private static final String KEY_REALTIME = "realtime";
    private static final String KEY_TRANSPORT = "transport";
    private static final String KEY_CUSTOM_RELAY_URL = "custom_relay_url";
    private static final String KEY_CUSTOM_RELAY_TOKEN = "custom_relay_token";
    private static final String[] SECRET_FIELDS = {"streamToken", "privateKey", "auth"};
    private static final int NETWORK_TIMEOUT_MS = 8000;
    private static final int MAX_STATUS_BYTES = 16 * 1024;
    private static final int MAX_JSON_BYTES = 8 * 1024 * 1024;
    private static final Object LOCK = new Object();
    private static final ConcurrentHashMap<String, Object> ORIGIN_LOCKS =
        new ConcurrentHashMap<>();
    private static final Set<String> SYNC_IN_FLIGHT = ConcurrentHashMap.newKeySet();
    private static final PushRelayProtocol.RecentMessageIds RECENT_MESSAGES =
        new PushRelayProtocol.RecentMessageIds(256);

    private static volatile Runnable changeListener;

    private BuiltInPushManager() {}

    private static Object originLock(String origin) {
        return ORIGIN_LOCKS.computeIfAbsent(origin, key -> new Object());
    }

    static final class SpacePushState {
        final String origin;
        final boolean enabled;
        final String status;

        SpacePushState(String origin, boolean enabled, String status) {
            this.origin = origin;
            this.enabled = enabled;
            this.status = status;
        }
    }

    /** One Space's built-in relay subscription and keys. */
    static final class Record {
        final String origin;
        boolean enabled;
        String status;
        String relayUrl;
        String channelId;
        String streamToken;
        String pushUrl;
        String p256dh;
        String privateKey;
        String auth;
        String sessionFingerprint;
        boolean customRelay;

        Record(String origin) {
            this.origin = origin;
            this.status = "off";
        }
    }

    /** A localizable failure carrying the state the record should remember. */
    static final class PushFailure extends IllegalStateException {
        final String nextStatus;

        PushFailure(String message, String nextStatus) {
            super(message);
            this.nextStatus = nextStatus;
        }
    }

    private static final class HttpResult {
        final int status;
        final String body;

        HttpResult(int status, String body) {
            this.status = status;
            this.body = body;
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

    static boolean isAvailable(Context context, String origin) {
        if (context == null) return false;
        try {
            return isAvailable(context, new SpaceStore(context).spaces(), origin);
        } catch (RuntimeException ignored) {
            return false;
        }
    }

    static boolean isAvailable(Context context, SpaceList spaces, String origin) {
        if (context == null || spaces == null || origin == null) return false;
        String saved = spaces.savedOrigin(origin);
        if (saved == null) return false;
        // Direct Spaces and loopback Local Spaces reach a relay only through
        // the explicit custom Push Relay configuration.
        if (spaces.isDirect(saved) || !saved.startsWith("https://")) {
            return hasCustomRelay(context);
        }
        return true;
    }

    static boolean anyAvailable(Context context) {
        if (context == null) return false;
        SpaceList spaces = new SpaceStore(context).spaces();
        for (String origin : spaces.origins()) {
            if (isAvailable(context, spaces, origin)) return true;
        }
        return false;
    }

    static String customRelayUrl(Context context) {
        if (context == null) return null;
        synchronized (LOCK) {
            return PushRelayProtocol.normalizeCustomRelayUrl(
                prefs(context).getString(KEY_CUSTOM_RELAY_URL, null)
            );
        }
    }

    static String customRelayToken(Context context) {
        if (context == null) return null;
        synchronized (LOCK) {
            SharedPreferences sp = prefs(context);
            String stored = sp.getString(KEY_CUSTOM_RELAY_TOKEN, null);
            if (stored == null || stored.isEmpty()) return null;
            PushSecretStore.Decoded decoded = PushSecretKey.decode(
                Collections.singletonMap(KEY_CUSTOM_RELAY_TOKEN, stored)
            );
            if (decoded.unavailable) return null;
            if (decoded.unreadable) {
                // Unreadable relay credential: clear only this setting.
                sp.edit().remove(KEY_CUSTOM_RELAY_TOKEN).apply();
                return null;
            }
            String token = PushRelayProtocol.normalizeCustomRelayToken(
                decoded.values.get(KEY_CUSTOM_RELAY_TOKEN)
            );
            if (decoded.needsMigration && token != null) {
                Map<String, String> encrypted = PushSecretKey.protect(
                    Collections.singletonMap(KEY_CUSTOM_RELAY_TOKEN, token)
                );
                if (encrypted != null) {
                    sp.edit()
                        .putString(
                            KEY_CUSTOM_RELAY_TOKEN,
                            encrypted.get(KEY_CUSTOM_RELAY_TOKEN)
                        )
                        .apply();
                }
            }
            return token;
        }
    }

    static boolean hasCustomRelay(Context context) {
        return customRelayUrl(context) != null && customRelayToken(context) != null;
    }

    static boolean setCustomRelay(Context context, String url, String token) {
        Context app = context.getApplicationContext();
        synchronized (LOCK) {
            String protectedToken = null;
            if (token != null && !token.isEmpty()) {
                Map<String, String> encrypted = PushSecretKey.protect(
                    Collections.singletonMap(KEY_CUSTOM_RELAY_TOKEN, token)
                );
                if (encrypted == null) {
                    // Keep the existing setting untouched when encryption fails.
                    return false;
                }
                protectedToken = encrypted.get(KEY_CUSTOM_RELAY_TOKEN);
                if (protectedToken == null) {
                    return false;
                }
            }
            SharedPreferences.Editor editor = prefs(app)
                .edit()
                .putString(KEY_CUSTOM_RELAY_URL, url);
            if (protectedToken == null) {
                editor.remove(KEY_CUSTOM_RELAY_TOKEN);
            } else {
                editor.putString(KEY_CUSTOM_RELAY_TOKEN, protectedToken);
            }
            editor.apply();
        }
        notifyChanged();
        return true;
    }

    static boolean clearCustomRelay(Context context) {
        Context app = context.getApplicationContext();
        List<Record> removed = new ArrayList<>();
        synchronized (LOCK) {
            SharedPreferences sp = prefs(app);
            String clearedUrl = PushRelayProtocol.normalizeCustomRelayUrl(
                sp.getString(KEY_CUSTOM_RELAY_URL, null)
            );
            Map<String, Record> records = loadRecords(app);
            if (records == null) return false;
            boolean changed = false;
            Iterator<Map.Entry<String, Record>> it = records.entrySet().iterator();
            while (it.hasNext()) {
                Record record = it.next().getValue();
                boolean usesCustom =
                    record.customRelay
                        || (clearedUrl != null && clearedUrl.equals(record.relayUrl));
                if (usesCustom) {
                    removed.add(copyOf(record));
                    it.remove();
                    changed = true;
                }
            }
            if (changed && !saveRecords(app, records)) return false;
            sp.edit()
                .remove(KEY_CUSTOM_RELAY_URL)
                .remove(KEY_CUSTOM_RELAY_TOKEN)
                .apply();
        }
        syncBackground(app);
        notifyChanged();
        if (!removed.isEmpty()) {
            new Thread(
                () -> {
                    for (Record record : removed) {
                        cleanupRemote(app, record, null);
                    }
                },
                "neha-custom-relay-cleanup"
            ).start();
        }
        return true;
    }

    static boolean isRealTime(Context context) {
        synchronized (LOCK) {
            return prefs(context).getBoolean(KEY_REALTIME, true);
        }
    }

    static void setRealTime(Context context, boolean realtime) {
        Context app = context.getApplicationContext();
        synchronized (LOCK) {
            prefs(app).edit().putBoolean(KEY_REALTIME, realtime).apply();
        }
        if (!realtime && Boolean.TRUE.equals(streamable(app))) {
            PushPollWorker.schedulePeriodic(app);
            PushPollWorker.scheduleOneTime(app);
        }
        syncBackground(app);
        notifyChanged();
    }

    static String savedTransport(Context context) {
        synchronized (LOCK) {
            return prefs(context).getString(KEY_TRANSPORT, null);
        }
    }

    static void setTransport(Context context, String transport) {
        synchronized (LOCK) {
            prefs(context).edit().putString(KEY_TRANSPORT, transport).apply();
        }
        notifyChanged();
    }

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
                result.add(new SpacePushState(origin, false, "off"));
            } else {
                result.add(
                    new SpacePushState(
                        origin,
                        true,
                        record.status == null ? STATUS_REGISTERING : record.status
                    )
                );
            }
        }
        return result;
    }

    static boolean hasRecord(Context context, String origin) {
        if (context == null || origin == null) return false;
        String normalized = normalizeOrigin(origin);
        if (normalized == null) return false;
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            return records != null && records.containsKey(normalized);
        }
    }

    /**
     * Whether any enabled built-in record is currently streaming/pollable, or
     * {@code null} while the keystore is temporarily unavailable so callers
     * leave the running service alone.
     */
    private static Boolean streamable(Context context) {
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            if (records == null) return null;
            for (Record record : records.values()) {
                if (isStreamable(record)) return true;
            }
            return false;
        }
    }

    private static boolean isStreamable(Record record) {
        return record != null
            && record.enabled
            && STATUS_ACTIVE.equals(record.status)
            && record.relayUrl != null
            && record.channelId != null
            && record.streamToken != null;
    }

    /**
     * Active stream/poll groups by relay URL, or {@code null} while the
     * keystore is temporarily unavailable so callers leave the running service
     * alone.
     */
    static List<PushRelayProtocol.StreamGroup> streamGroups(Context context) {
        List<Record> records = new ArrayList<>();
        synchronized (LOCK) {
            Map<String, Record> loaded = loadRecords(context);
            if (loaded == null) return null;
            records.addAll(loaded.values());
        }
        Collections.sort(
            records,
            Comparator.comparing(record -> record.origin)
        );
        List<PushRelayProtocol.ChannelBinding> bindings = new ArrayList<>();
        for (Record record : records) {
            if (!isStreamable(record)) continue;
            bindings.add(
                new PushRelayProtocol.ChannelBinding(
                    record.origin,
                    record.relayUrl,
                    record.channelId,
                    record.streamToken
                )
            );
        }
        return PushRelayProtocol.streamGroups(bindings);
    }

    /**
     * Enables the built-in transport for one Space.
     *
     * <p>Runs network I/O and must be called off the main thread. Throws
     * {@link PushFailure} (an {@link IllegalStateException}) with a localized
     * message when the Space cannot use the built-in relay.
     */
    static void enable(Context context, String origin) {
        enable(context, origin, null);
    }

    static void enable(
        Context context,
        String origin,
        UnifiedPushManager.Transport directTransport
    ) {
        enableInternal(context, origin, false, directTransport);
    }

    private static void enableInternal(
        Context context,
        String origin,
        boolean requireExisting,
        UnifiedPushManager.Transport directTransport
    ) {
        Context app = context.getApplicationContext();
        String normalized = normalizeOrigin(origin);
        if (normalized == null) {
            throw new PushFailure(
                app.getString(R.string.error_push_builtin_unavailable),
                STATUS_FAILED
            );
        }
        synchronized (originLock(normalized)) {
            SpaceList spaces = new SpaceStore(app).spaces();
            boolean direct = spaces.isDirect(normalized);
            if (!isAvailable(app, spaces, normalized) || (direct && directTransport == null)) {
                throw new PushFailure(
                    app.getString(R.string.error_push_builtin_unavailable),
                    STATUS_FAILED
                );
            }
            Record previous;
            synchronized (LOCK) {
                Map<String, Record> records = loadRecords(app);
                if (records == null) {
                    throw unavailableFailure(app);
                }
                Record saved = records.get(normalized);
                if (requireExisting) {
                    if (saved == null || !saved.enabled) return;
                    if (STATUS_ACTIVE.equals(saved.status) && saved.channelId != null) {
                        return;
                    }
                }
                previous = saved == null ? null : copyOf(saved);
            }
            String cookies = direct
                ? directTransport.cookieHeader()
                : UnifiedPushManager.authCookiesFor(normalized);
            if (cookies == null || cookies.isEmpty()) {
                fail(
                    app,
                    normalized,
                    previous,
                    STATUS_SIGNIN,
                    R.string.error_push_signin_required
                );
            }
            HttpResult statusResp;
            if (direct) {
                try {
                    UnifiedPushManager.HttpResult response = directTransport.get(Endpoints.Space.PUSH);
                    statusResp = new HttpResult(response.status, response.body);
                } catch (IOException | RuntimeException failed) {
                    statusResp = new HttpResult(-1, null);
                }
            } else {
                statusResp = httpGet(normalized + Endpoints.Space.PUSH, normalized, cookies);
            }
            if (statusResp.status == 401 || statusResp.status == 403) {
                fail(
                    app,
                    normalized,
                    previous,
                    STATUS_SIGNIN,
                    R.string.error_push_signin_required
                );
            }
            if (statusResp.status < 200 || statusResp.status >= 300 || statusResp.body == null) {
                fail(app, normalized, previous, STATUS_FAILED, R.string.error_push_unavailable);
            }
            PushRelayProtocol.PushStatus status = PushRelayProtocol.parsePushStatus(
                statusResp.body
            );
            if (status == null) {
                fail(
                    app,
                    normalized,
                    previous,
                    STATUS_FAILED,
                    R.string.error_push_builtin_unavailable
                );
            }
            String customUrl = customRelayUrl(app);
            String customToken = customRelayToken(app);
            boolean customConfigured = customUrl != null && customToken != null;
            String relayUrl = null;
            String relayOrigin = null;
            String relayCookies = null;
            boolean useCustom = false;
            if (!direct) {
                String rootOrigin = expectedRootOrigin(app, normalized);
                String pinned = PushRelayProtocol.pinnedDeploymentRelayUrl(
                    status.relayUrl,
                    rootOrigin
                );
                if (pinned != null) {
                    relayUrl = pinned;
                    relayOrigin = PushRelayProtocol.relayOrigin(relayUrl);
                    relayCookies = relayCookiesFor(normalized, rootOrigin);
                }
            }
            if (relayUrl == null) {
                if (!customConfigured) {
                    fail(
                        app,
                        normalized,
                        previous,
                        STATUS_FAILED,
                        R.string.error_push_builtin_unavailable
                    );
                }
                useCustom = true;
                relayUrl = customUrl;
                relayOrigin = PushRelayProtocol.relayOrigin(relayUrl);
                if (relayOrigin == null) {
                    fail(
                        app,
                        normalized,
                        previous,
                        STATUS_FAILED,
                        R.string.error_push_builtin_unavailable
                    );
                }
            }
            WebPushCrypto.KeyMaterial keys;
            try {
                keys = WebPushCrypto.generateKeys();
            } catch (GeneralSecurityException failed) {
                fail(app, normalized, previous, STATUS_FAILED, R.string.error_push_unavailable);
                return;
            }
            if (previous != null) {
                cleanupRemote(app, previous, directTransport);
                synchronized (LOCK) {
                    Map<String, Record> records = loadRecords(app);
                    if (records == null) {
                        throw unavailableFailure(app);
                    }
                    Record current = records.get(normalized);
                    if (
                        current != null
                            && previous.channelId != null
                            && previous.channelId.equals(current.channelId)
                    ) {
                        current.relayUrl = null;
                        current.channelId = null;
                        current.streamToken = null;
                        current.pushUrl = null;
                        current.sessionFingerprint = null;
                        if (!saveRecords(app, records)) {
                            throw unavailableFailure(app);
                        }
                    }
                }
            }
            HttpResult created = httpJson(
                "POST",
                relayUrl + "/channels",
                relayOrigin,
                useCustom ? null : relayCookies,
                "{}",
                useCustom ? "Bearer " + customToken : null
            );
            if (created.status == 401 || created.status == 403) {
                if (useCustom) {
                    fail(
                        app,
                        normalized,
                        previous,
                        STATUS_FAILED,
                        R.string.error_push_relay_token_rejected
                    );
                }
                fail(
                    app,
                    normalized,
                    previous,
                    STATUS_SIGNIN,
                    R.string.error_push_signin_required
                );
            }
            if (created.status == 404) {
                fail(
                    app,
                    normalized,
                    previous,
                    STATUS_FAILED,
                    R.string.error_push_builtin_unavailable
                );
            }
            if (created.status == 409) {
                fail(
                    app,
                    normalized,
                    previous,
                    STATUS_FAILED,
                    R.string.error_push_channel_limit
                );
            }
            if (created.status < 200 || created.status >= 300 || created.body == null) {
                fail(app, normalized, previous, STATUS_FAILED, R.string.error_push_unavailable);
            }
            PushRelayProtocol.CreatedChannel channel = PushRelayProtocol.parseCreatedChannel(
                created.body
            );
            if (channel == null) {
                fail(app, normalized, previous, STATUS_FAILED, R.string.error_push_unavailable);
            }
            if (!channel.pushUrl.equals(relayUrl + "/push/" + channel.channelId)) {
                deleteChannel(relayUrl, relayOrigin, channel.channelId, channel.streamToken);
                fail(app, normalized, previous, STATUS_FAILED, R.string.error_push_unavailable);
            }
            String subscribeBody = PushPayload.buildSubscribeBody(
                channel.pushUrl,
                keys.p256dh(),
                keys.auth()
            );
            int subscribedStatus;
            if (direct) {
                try {
                    subscribedStatus = directTransport.json(
                        "POST",
                        Endpoints.Space.PUSH_SUBSCRIPTIONS,
                        subscribeBody
                    );
                } catch (IOException | RuntimeException failed) {
                    subscribedStatus = -1;
                }
            } else {
                subscribedStatus = httpJson(
                    "POST",
                    normalized + Endpoints.Space.PUSH_SUBSCRIPTIONS,
                    normalized,
                    cookies,
                    subscribeBody
                ).status;
            }
            if (subscribedStatus == 401 || subscribedStatus == 403) {
                deleteChannel(relayUrl, relayOrigin, channel.channelId, channel.streamToken);
                fail(
                    app,
                    normalized,
                    previous,
                    STATUS_SIGNIN,
                    R.string.error_push_signin_required
                );
            }
            if (subscribedStatus < 200 || subscribedStatus >= 300) {
                deleteChannel(relayUrl, relayOrigin, channel.channelId, channel.streamToken);
                fail(app, normalized, previous, STATUS_FAILED, R.string.error_push_unavailable);
            }
            Record next = new Record(normalized);
            next.enabled = true;
            next.status = STATUS_ACTIVE;
            next.relayUrl = relayUrl;
            next.channelId = channel.channelId;
            next.streamToken = channel.streamToken;
            next.pushUrl = channel.pushUrl;
            next.p256dh = keys.p256dh();
            next.privateKey = keys.privateKey();
            next.auth = keys.auth();
            next.sessionFingerprint = WebPushCrypto.sha256Hex(cookies);
            next.customRelay = useCustom;
            boolean abandoned = false;
            synchronized (LOCK) {
                Map<String, Record> records = loadRecords(app);
                if (records == null) {
                    throw unavailableFailure(app);
                }
                if (requireExisting) {
                    Record current = records.get(normalized);
                    if (current == null || !current.enabled) {
                        abandoned = true;
                    }
                }
                if (!abandoned) {
                    records.put(normalized, next);
                    if (!saveRecords(app, records)) {
                        throw unavailableFailure(app);
                    }
                }
            }
            if (abandoned) {
                deleteChannel(relayUrl, relayOrigin, channel.channelId, channel.streamToken);
                String unsubscribeBody = PushPayload.buildUnsubscribeBody(channel.pushUrl);
                if (direct) {
                    try {
                        directTransport.json(
                            "DELETE",
                            Endpoints.Space.PUSH_SUBSCRIPTIONS,
                            unsubscribeBody
                        );
                    } catch (IOException | RuntimeException ignored) {
                        // The bridge may already be ending.
                    }
                } else {
                    httpJson(
                        "DELETE",
                        normalized + Endpoints.Space.PUSH_SUBSCRIPTIONS,
                        normalized,
                        cookies,
                        unsubscribeBody
                    );
                }
                return;
            }
            syncBackground(app);
            notifyChanged();
        }
    }

    private static void fail(
        Context context,
        String origin,
        Record previous,
        String nextStatus,
        int messageRes
    ) {
        if (previous != null) {
            synchronized (LOCK) {
                Map<String, Record> records = loadRecords(context);
                if (records != null) {
                    Record current = records.get(origin);
                    if (current != null) {
                        current.enabled = true;
                        current.status = nextStatus;
                        saveRecords(context, records);
                    }
                }
            }
            syncBackground(context);
            notifyChanged();
        }
        throw new PushFailure(context.getString(messageRes), nextStatus);
    }

    private static PushFailure unavailableFailure(Context context) {
        return new PushFailure(
            context.getString(R.string.error_push_unavailable),
            STATUS_FAILED
        );
    }

    static void disable(Context context, String origin) {
        cleanupForForget(context, origin, null);
    }

    static void disable(
        Context context,
        String origin,
        UnifiedPushManager.Transport directTransport
    ) {
        cleanupForForget(context, origin, directTransport);
    }

    static void cleanupForForget(Context context, String origin) {
        cleanupForForget(context, origin, null);
    }

    static void cleanupForForget(
        Context context,
        String origin,
        UnifiedPushManager.Transport directTransport
    ) {
        if (context == null || origin == null) return;
        Context app = context.getApplicationContext();
        String normalized = normalizeOrigin(origin);
        if (normalized == null) return;
        synchronized (originLock(normalized)) {
            Record removed;
            synchronized (LOCK) {
                Map<String, Record> records = loadRecords(app);
                if (records == null) return;
                removed = records.remove(normalized);
                if (removed != null && !saveRecords(app, records)) return;
            }
            if (removed == null) return;
            cleanupRemote(app, removed, directTransport);
            syncBackground(app);
            notifyChanged();
        }
    }

    private static void cleanupRemote(
        Context context,
        Record record,
        UnifiedPushManager.Transport directTransport
    ) {
        if (record == null) return;
        if (record.pushUrl != null && !record.pushUrl.isEmpty()) {
            String body = PushPayload.buildUnsubscribeBody(record.pushUrl);
            if (directTransport != null) {
                try {
                    directTransport.json("DELETE", Endpoints.Space.PUSH_SUBSCRIPTIONS, body);
                } catch (IOException | RuntimeException ignored) {
                    // The temporary bridge may be gone; the Space drops a 404/410 endpoint.
                }
            } else {
                String cookies = UnifiedPushManager.authCookiesFor(record.origin);
                if (cookies != null) {
                    httpJson(
                        "DELETE",
                        record.origin + Endpoints.Space.PUSH_SUBSCRIPTIONS,
                        record.origin,
                        cookies,
                        body
                    );
                }
            }
        }
        if (
            record.relayUrl != null
                && record.channelId != null
                && record.streamToken != null
        ) {
            String relayOrigin = PushRelayProtocol.relayOrigin(record.relayUrl);
            if (relayOrigin != null) {
                deleteChannel(
                    record.relayUrl,
                    relayOrigin,
                    record.channelId,
                    record.streamToken
                );
            }
        }
    }

    static void deleteChannel(
        String relayUrl,
        String relayOrigin,
        String channelId,
        String streamToken
    ) {
        httpJson(
            "DELETE",
            relayUrl + "/channels/" + channelId,
            relayOrigin,
            null,
            PushRelayProtocol.buildDeleteChannelBody(streamToken)
        );
    }

    /**
     * Silently re-subscribes when the Space's session cookie rotated, or
     * recovers a record that a 401/410 marked for sign-in/reconnect.
     */
    static void syncSessionIfNeeded(Context context, String origin) {
        syncSessionIfNeeded(context, origin, null);
    }

    static void syncSessionIfNeeded(
        Context context,
        String origin,
        UnifiedPushManager.Transport directTransport
    ) {
        if (context == null || origin == null) return;
        Context app = context.getApplicationContext();
        String normalized = normalizeOrigin(origin);
        if (normalized == null) return;
        SpaceList spaces = new SpaceStore(app).spaces();
        boolean direct = spaces.isDirect(normalized);
        if (direct && directTransport == null) return;
        Record snapshot;
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(app);
            if (records == null) return;
            Record record = records.get(normalized);
            if (record == null || !record.enabled) return;
            snapshot = copyOf(record);
        }
        boolean active = STATUS_ACTIVE.equals(snapshot.status);
        if (
            active
                && (
                    snapshot.pushUrl == null
                        || snapshot.p256dh == null
                        || snapshot.auth == null
                )
        ) {
            return;
        }
        String cookies = direct
            ? directTransport.cookieHeader()
            : UnifiedPushManager.authCookiesFor(normalized);
        if (cookies == null || cookies.isEmpty()) return;
        String fingerprint = WebPushCrypto.sha256Hex(cookies);
        if (active && fingerprint.equals(snapshot.sessionFingerprint)) {
            return;
        }
        if (!SYNC_IN_FLIGHT.add(normalized)) return;
        try {
            new Thread(
                () -> {
                    try {
                        if (!active) {
                            if (direct && !hasCustomRelay(app)) return;
                            // A failed, signed-out, or expired-channel record has no
                            // usable subscription left; rebuild channel + subscription.
                            try {
                                enableInternal(app, normalized, true, directTransport);
                            } catch (PushFailure ignored) {
                                // enableInternal() already persisted the next status.
                            }
                            return;
                        }
                        synchronized (originLock(normalized)) {
                            Record current;
                            synchronized (LOCK) {
                                Map<String, Record> records = loadRecords(app);
                                if (records == null) return;
                                current = records.get(normalized);
                                if (current == null || !current.enabled) return;
                                if (
                                    STATUS_ACTIVE.equals(current.status)
                                        && fingerprint.equals(current.sessionFingerprint)
                                ) {
                                    return;
                                }
                            }
                            String subscribeBody = PushPayload.buildSubscribeBody(
                                snapshot.pushUrl,
                                snapshot.p256dh,
                                snapshot.auth
                            );
                            int responseStatus;
                            if (direct) {
                                try {
                                    responseStatus = directTransport.json(
                                        "POST",
                                        Endpoints.Space.PUSH_SUBSCRIPTIONS,
                                        subscribeBody
                                    );
                                } catch (IOException | RuntimeException failed) {
                                    return;
                                }
                            } else {
                                responseStatus = httpJson(
                                    "POST",
                                    normalized + Endpoints.Space.PUSH_SUBSCRIPTIONS,
                                    normalized,
                                    cookies,
                                    subscribeBody
                                ).status;
                            }
                            if (responseStatus >= 200 && responseStatus < 300) {
                                boolean changed = false;
                                synchronized (LOCK) {
                                    Map<String, Record> records = loadRecords(app);
                                    if (records != null) {
                                        Record latest = records.get(normalized);
                                        if (
                                            latest != null
                                                && latest.enabled
                                                && snapshot.channelId != null
                                                && snapshot.channelId.equals(
                                                    latest.channelId
                                                )
                                        ) {
                                            latest.status = STATUS_ACTIVE;
                                            latest.sessionFingerprint = fingerprint;
                                            changed = saveRecords(app, records);
                                        }
                                    }
                                }
                                if (changed) {
                                    syncBackground(app);
                                    notifyChanged();
                                }
                            } else if (
                                responseStatus == 401 || responseStatus == 403
                            ) {
                                boolean changed = false;
                                synchronized (LOCK) {
                                    Map<String, Record> records = loadRecords(app);
                                    if (records != null) {
                                        Record latest = records.get(normalized);
                                        if (
                                            latest != null
                                                && latest.enabled
                                                && snapshot.channelId != null
                                                && snapshot.channelId.equals(
                                                    latest.channelId
                                                )
                                        ) {
                                            latest.status = STATUS_SIGNIN;
                                            changed = saveRecords(app, records);
                                        }
                                    }
                                }
                                if (changed) {
                                    syncBackground(app);
                                    notifyChanged();
                                }
                            }
                        }
                    } finally {
                        SYNC_IN_FLIGHT.remove(normalized);
                    }
                },
                "neha-builtin-push-sync"
            ).start();
        } catch (RuntimeException | Error failed) {
            SYNC_IN_FLIGHT.remove(normalized);
            throw failed;
        }
    }

    /** Starts or stops the foreground stream and WorkManager fallback to match prefs. */
    static void syncBackground(Context context) {
        if (context == null) return;
        Context app = context.getApplicationContext();
        Boolean canStream = streamable(app);
        if (canStream == null) return;
        if (!canStream) {
            PushStreamService.stop(app);
            PushPollWorker.cancelAll(app);
            return;
        }
        PushPollWorker.schedulePeriodic(app);
        if (isRealTime(app)) {
            PushStreamService.start(app);
        } else {
            PushStreamService.stop(app);
        }
    }

    /** Restores background delivery when the chooser surfaces, without cancelling work. */
    static void ensureBackground(Context context) {
        if (context == null) return;
        Context app = context.getApplicationContext();
        Boolean canStream = streamable(app);
        if (canStream == null) return;
        if (!canStream) {
            PushStreamService.stop(app);
            return;
        }
        PushPollWorker.schedulePeriodic(app);
        if (isRealTime(app)) {
            PushStreamService.start(app);
        } else {
            PushStreamService.stop(app);
        }
    }

    static boolean markGroupStatus(
        Context context,
        PushRelayProtocol.StreamGroup group,
        String status
    ) {
        if (group == null) return false;
        return markChannelsStatus(context, group.channels, status);
    }

    static boolean markChannelsStatus(
        Context context,
        List<PushRelayProtocol.ChannelBinding> channels,
        String status
    ) {
        if (context == null || channels == null || channels.isEmpty() || status == null) {
            return false;
        }
        Context app = context.getApplicationContext();
        boolean changed = false;
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(app);
            if (records == null) return false;
            for (PushRelayProtocol.ChannelBinding binding : channels) {
                Record record = records.get(binding.origin);
                if (record == null || !record.enabled) continue;
                if (!binding.channelId.equals(record.channelId)) continue;
                if (status.equals(record.status)) continue;
                record.status = status;
                changed = true;
            }
            if (changed && !saveRecords(app, records)) return false;
        }
        if (changed) {
            syncBackground(app);
            notifyChanged();
        }
        return changed;
    }

    /**
     * Handles a 401/403/410 response for a stream/poll/ack group.
     *
     * <p>For a multiplexed group, probes each binding individually so one
     * expired or revoked channel does not take down healthy Spaces on the same
     * relay. Returns {@code true} when any channel status was updated (or the
     * single-channel group was marked for reconnect), and {@code false} when
     * no individual channel failed so the caller should back off instead of
     * tight-looping.
     */
    static boolean handleGroupAuthError(
        Context context,
        PushRelayProtocol.StreamGroup group
    ) {
        if (context == null || group == null || group.channels.isEmpty()) return false;
        Context app = context.getApplicationContext();
        if (group.channels.size() <= 1) {
            markGroupStatus(app, group, STATUS_RECONNECT);
            return true;
        }
        String relayOrigin = PushRelayProtocol.relayOrigin(group.relayUrl);
        if (relayOrigin == null) {
            markGroupStatus(app, group, STATUS_FAILED);
            return true;
        }
        PushRelayProtocol.GroupAuthIsolation isolation =
            probeAndApplyAuthIsolation(app, group, relayOrigin);
        return isolation.relayUnavailable || !isolation.failed.isEmpty();
    }

    private static PushRelayProtocol.GroupAuthIsolation probeAndApplyAuthIsolation(
        Context app,
        PushRelayProtocol.StreamGroup group,
        String relayOrigin
    ) {
        PushRelayProtocol.GroupAuthIsolation isolation =
            PushRelayProtocol.isolateGroupAuthError(
                group,
                binding ->
                    httpJson(
                        "POST",
                        group.relayUrl + "/poll",
                        relayOrigin,
                        null,
                        PushRelayProtocol.buildPollBody(Collections.singletonList(binding))
                    ).status
            );
        if (isolation.relayUnavailable) {
            markGroupStatus(app, group, STATUS_FAILED);
        } else if (!isolation.failed.isEmpty()) {
            markChannelsStatus(app, isolation.failed, STATUS_RECONNECT);
        }
        return isolation;
    }

    /** Decrypts and shows one relayed message; returns true when it was addressed to us. */
    static boolean deliverMessage(
        Context context,
        PushRelayProtocol.RelayMessage message
    ) {
        if (context == null || message == null) return false;
        Record matched = null;
        synchronized (LOCK) {
            Map<String, Record> records = loadRecords(context);
            if (records == null) return false;
            for (Record record : records.values()) {
                if (record.enabled && message.channelId.equals(record.channelId)) {
                    matched = copyOf(record);
                    break;
                }
            }
        }
        if (matched == null) return false;
        if (!RECENT_MESSAGES.markIfNew(message.channelId, message.id)) {
            return true;
        }
        PushNotifications.deliver(
            context,
            matched.origin,
            matched.privateKey,
            matched.p256dh,
            matched.auth,
            message.payload
        );
        return true;
    }

    /**
     * One WorkManager poll pass: poll each relay group, show messages, and ACK.
     * Returns {@code false} while the keystore is temporarily unavailable so
     * callers can retry instead of dropping the pass.
     */
    static boolean pollAll(Context context) {
        Context app = context.getApplicationContext();
        List<PushRelayProtocol.StreamGroup> groups = streamGroups(app);
        if (groups == null) return false;
        for (PushRelayProtocol.StreamGroup group : groups) {
            pollGroup(app, group, true);
        }
        return true;
    }

    private static void pollGroup(
        Context app,
        PushRelayProtocol.StreamGroup group,
        boolean allowRetryAfterIsolation
    ) {
        String relayOrigin = PushRelayProtocol.relayOrigin(group.relayUrl);
        if (relayOrigin == null) return;
        HttpResult polled = httpJson(
            "POST",
            group.relayUrl + "/poll",
            relayOrigin,
            null,
            PushRelayProtocol.buildPollBody(group.channels)
        );
        if (polled.status == 401 || polled.status == 403 || polled.status == 410) {
            if (allowRetryAfterIsolation && group.channels.size() > 1) {
                PushRelayProtocol.GroupAuthIsolation isolation =
                    probeAndApplyAuthIsolation(app, group, relayOrigin);
                if (
                    !isolation.relayUnavailable
                        && !isolation.failed.isEmpty()
                        && !isolation.remaining.isEmpty()
                ) {
                    pollGroup(
                        app,
                        new PushRelayProtocol.StreamGroup(group.relayUrl, isolation.remaining),
                        false
                    );
                }
            } else {
                handleGroupAuthError(app, group);
            }
            return;
        }
        if (polled.status == 404) {
            markGroupStatus(app, group, STATUS_FAILED);
            return;
        }
        if (polled.status < 200 || polled.status >= 300 || polled.body == null) {
            return;
        }
        List<PushRelayProtocol.RelayMessage> messages =
            PushRelayProtocol.parsePollResponse(polled.body);
        if (messages == null || messages.isEmpty()) return;
        List<PushRelayProtocol.Ack> acks = new ArrayList<>();
        for (PushRelayProtocol.RelayMessage message : messages) {
            PushRelayProtocol.ChannelBinding binding = group.channel(message.channelId);
            if (binding == null) continue;
            if (!deliverMessage(app, message)) continue;
            acks.add(
                new PushRelayProtocol.Ack(
                    binding.channelId,
                    binding.streamToken,
                    message.id
                )
            );
        }
        if (acks.isEmpty()) return;
        for (String body : PushRelayProtocol.buildAckBodies(acks)) {
            HttpResult acked = httpJson(
                "POST",
                group.relayUrl + "/ack",
                relayOrigin,
                null,
                body
            );
            if (
                acked.status == 401
                    || acked.status == 403
                    || acked.status == 410
            ) {
                handleGroupAuthError(app, group);
                break;
            }
        }
    }

    /** Restores background delivery after boot or an app update, never throwing. */
    static void onBoot(Context context) {
        Context app = context.getApplicationContext();
        if (!Boolean.TRUE.equals(streamable(app))) return;
        PushPollWorker.schedulePeriodic(app);
        if (isRealTime(app)) {
            PushStreamService.start(app);
        } else {
            PushPollWorker.scheduleOneTime(app);
        }
    }

    private static String normalizeOrigin(String origin) {
        if (origin == null) return null;
        try {
            return SpaceAddress.parse(origin).origin();
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    private static String expectedRootOrigin(Context context, String origin) {
        SpaceList spaces = new SpaceStore(context).spaces();
        SpaceBootstrap bootstrap = spaces.bootstrapOf(origin);
        if (bootstrap == null) return origin;
        if (bootstrap.isSubdomain()) {
            return bootstrap.rootOrigin();
        }
        return origin;
    }

    private static String cookieString(String origin) {
        try {
            return CookieManager.getInstance().getCookie(origin);
        } catch (RuntimeException ignored) {
            return null;
        }
    }

    private static String relayCookiesFor(String spaceOrigin, String rootOrigin) {
        String allSpace = cookieString(spaceOrigin);
        if (spaceOrigin.equals(rootOrigin)) {
            // SingleOrigin: the Host and Space share one origin; send its
            // Space/Host cookies exactly like the Space API calls do.
            return UnifiedPushManager.authCookiesFor(spaceOrigin);
        }
        // Subdomain: the Host prefers a Host Session cookie over a Space
        // Session cookie, so send only the Space cookie to bind the relay
        // channel to that Space for member-removal cascade. Fall back to a
        // root Host Session when no Space cookie is present.
        String space = SpaceBootstrap.spaceCookies(allSpace);
        if (space != null) return space;
        return SpaceBootstrap.hostCookies(cookieString(rootOrigin));
    }

    private static HttpResult httpGet(
        String urlString,
        String origin,
        String cookieHeader
    ) {
        HttpURLConnection conn = null;
        try {
            conn = (HttpURLConnection) new URL(urlString).openConnection();
            conn.setRequestMethod("GET");
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(NETWORK_TIMEOUT_MS);
            conn.setReadTimeout(NETWORK_TIMEOUT_MS);
            conn.setRequestProperty("Accept", "application/json");
            conn.setRequestProperty("Origin", origin);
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

    private static HttpResult httpJson(
        String method,
        String urlString,
        String origin,
        String cookieHeader,
        String jsonBody
    ) {
        return httpJson(method, urlString, origin, cookieHeader, jsonBody, null);
    }

    private static HttpResult httpJson(
        String method,
        String urlString,
        String origin,
        String cookieHeader,
        String jsonBody,
        String authorization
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
                return new HttpResult(status, readBounded(in, MAX_JSON_BYTES));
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

    private static Record copyOf(Record source) {
        Record copy = new Record(source.origin);
        copy.enabled = source.enabled;
        copy.status = source.status;
        copy.relayUrl = source.relayUrl;
        copy.channelId = source.channelId;
        copy.streamToken = source.streamToken;
        copy.pushUrl = source.pushUrl;
        copy.p256dh = source.p256dh;
        copy.privateKey = source.privateKey;
        copy.auth = source.auth;
        copy.sessionFingerprint = source.sessionFingerprint;
        copy.customRelay = source.customRelay;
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
                record.relayUrl = optNonEmpty(item, "relayUrl");
                record.channelId = optNonEmpty(item, "channelId");
                record.pushUrl = optNonEmpty(item, "pushUrl");
                record.p256dh = optNonEmpty(item, "p256dh");
                record.sessionFingerprint = optNonEmpty(item, "sessionFingerprint");
                record.customRelay = item.optBoolean("customRelay", false);
                PushSecretStore.Decoded decoded = PushSecretKey.decode(
                    storedSecretFields(item)
                );
                if (decoded.unavailable) return null;
                if (decoded.unreadable) {
                    rewrite = true;
                    if (!record.enabled) continue;
                    // Fail closed: clear this unreadable channel and keep the Space
                    // enabled so the next sync re-registers cleanly.
                    if (STATUS_ACTIVE.equals(record.status)) {
                        record.status = STATUS_RECONNECT;
                    }
                    record.relayUrl = null;
                    record.channelId = null;
                    record.pushUrl = null;
                    record.p256dh = null;
                    record.sessionFingerprint = null;
                } else {
                    record.streamToken = decoded.values.get("streamToken");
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
        fields.put("streamToken", record.streamToken);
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
                if (r.relayUrl != null) item.put("relayUrl", r.relayUrl);
                if (r.channelId != null) item.put("channelId", r.channelId);
                Map<String, String> encrypted = PushSecretKey.protect(
                    plainSecretFields(r)
                );
                if (encrypted == null) return false;
                for (Map.Entry<String, String> secret : encrypted.entrySet()) {
                    item.put(secret.getKey(), secret.getValue());
                }
                if (r.pushUrl != null) item.put("pushUrl", r.pushUrl);
                if (r.p256dh != null) item.put("p256dh", r.p256dh);
                if (r.sessionFingerprint != null) {
                    item.put("sessionFingerprint", r.sessionFingerprint);
                }
                if (r.customRelay) {
                    item.put("customRelay", true);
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
