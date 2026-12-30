package ai.neha.android;

import android.app.BroadcastOptions;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.os.Build;
import java.io.IOException;
import java.security.GeneralSecurityException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.HashMap;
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
    static void enable(Context context, String origin, String distributorPkg, PushHttpClient.Transport directTransport) {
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

        PushHttpClient.Transport transport = transport(context, normalizedOrigin, directTransport);
        if (transport == null) {
            throw new IllegalStateException(
                context.getString(R.string.error_push_signin_required)
            );
        }
        String cookieHeader = transport.cookieHeader();
        PushHttpClient.HttpResult statusResp;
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
    static void cleanupForForget(Context context, String origin, PushHttpClient.Transport directTransport) {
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
            PushHttpClient.Transport transport = transport(context, normalizedOrigin, directTransport);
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
    static void syncSessionIfNeeded(Context context, String origin, PushHttpClient.Transport directTransport) {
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
        PushHttpClient.Transport transport = transport(context, normalizedOrigin, directTransport);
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

        String cookies = PushHttpClient.authCookiesFor(matched.origin);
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
            String cookies = PushHttpClient.authCookiesFor(removed.origin);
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
        int status = PushHttpClient.httpJsonStatus("POST", origin + Endpoints.Space.PUSH_SUBSCRIPTIONS, origin, cookieHeader, body);
        return status >= 200 && status < 300;
    }

    private static void unsubscribeOnSpace(String origin, String endpoint, String cookieHeader) {
        String body = PushPayload.buildUnsubscribeBody(endpoint);
        PushHttpClient.httpJsonStatus("DELETE", origin + Endpoints.Space.PUSH_SUBSCRIPTIONS, origin, cookieHeader, body);
    }

    private static PushHttpClient.Transport transport(
        Context context,
        String origin,
        PushHttpClient.Transport directTransport
    ) {
        if (directTransport != null) return directTransport;
        if (new SpaceStore(context).spaces().isDirect(origin)) return null;
        String cookies = PushHttpClient.authCookiesFor(origin);
        return cookies == null ? null : PushHttpClient.hostTransport(origin, cookies);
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

    private static final PushRecordStore.Codec<Record> CODEC = new PushRecordStore.Codec<Record>() {
        @Override
        public Record newRecord(String origin) {
            return new Record(origin);
        }

        @Override
        public void readFields(JSONObject item, Record record) {
            record.enabled = item.optBoolean("enabled", false);
            record.status = item.optString("status", "off");
            record.distributor = optNonEmpty(item, "distributor");
            record.p256dh = optNonEmpty(item, "p256dh");
            record.endpoint = optNonEmpty(item, "endpoint");
            record.sessionFingerprint = optNonEmpty(item, "sessionFingerprint");
        }

        @Override
        public void writeFields(JSONObject item, Record record) throws JSONException {
            item.put("enabled", record.enabled);
            item.put("status", record.status == null ? "off" : record.status);
            if (record.distributor != null) item.put("distributor", record.distributor);
            if (record.p256dh != null) item.put("p256dh", record.p256dh);
            if (record.endpoint != null) item.put("endpoint", record.endpoint);
            if (record.sessionFingerprint != null) {
                item.put("sessionFingerprint", record.sessionFingerprint);
            }
        }

        @Override
        public String[] secretFieldNames() {
            return SECRET_FIELDS;
        }

        @Override
        public Map<String, String> secretFields(Record record) {
            Map<String, String> fields = new HashMap<>();
            fields.put("token", record.token);
            fields.put("privateKey", record.privateKey);
            fields.put("auth", record.auth);
            return fields;
        }

        @Override
        public void applySecrets(Record record, Map<String, String> values) {
            record.token = values.get("token");
            record.privateKey = values.get("privateKey");
            record.auth = values.get("auth");
        }

        @Override
        public void failClosed(Record record) {
            // Fail closed: the registration cannot decrypt its keys, so
            // clear it and leave the failure visible until re-enabled.
            record.status = "failed";
            record.p256dh = null;
            record.endpoint = null;
            record.sessionFingerprint = null;
        }

        @Override
        public boolean enabled(Record record) {
            return record.enabled;
        }
    };

    private static PushRecordStore<Record> store(Context context) {
        return new PushRecordStore<>(context, PREFS_FILE, KEY_RECORDS, CODEC);
    }

    private static SharedPreferences prefs(Context context) {
        return context.getSharedPreferences(PREFS_FILE, Context.MODE_PRIVATE);
    }

    /** Loads and decrypts records; null leaves all stored state untouched. */
    private static Map<String, Record> loadRecords(Context context) {
        return store(context).load();
    }

    /** Encrypts and stores the records; false means nothing was written. */
    private static boolean saveRecords(Context context, Map<String, Record> records) {
        return store(context).save(records);
    }

    private static String optNonEmpty(JSONObject obj, String key) {
        String val = obj.optString(key, "");
        return val.isEmpty() ? null : val;
    }

}
