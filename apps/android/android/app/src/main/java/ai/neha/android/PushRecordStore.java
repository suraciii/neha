package ai.neha.android;

import android.content.Context;
import android.content.SharedPreferences;
import java.util.HashMap;
import java.util.Iterator;
import java.util.Map;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Encrypted {@code SharedPreferences} storage shared by the two Push managers.
 *
 * <p>Each manager supplies a {@link Codec} for its own record shape and keeps
 * its own relay or UnifiedPush protocol logic; there is no shared Push base
 * class. The store owns only the record map envelope, secret-field encryption
 * through {@link PushSecretKey}, and the fail-closed read rules:
 *
 * <ul>
 *   <li>a temporarily unavailable key store returns {@code null} so callers
 *       leave stored state untouched;</li>
 *   <li>an unreadable record is cleared and flagged for rewrite, keeping an
 *       enabled Space enabled so the next sync re-registers cleanly;</li>
 *   <li>unparseable storage returns {@code null} instead of looking empty.</li>
 * </ul>
 *
 * <p>Callers hold their manager's lock around {@link #load} and {@link #save}.
 */
final class PushRecordStore<R> {

    /** The manager-specific record shape inside one origin's stored object. */
    interface Codec<R> {
        R newRecord(String origin);

        /** Reads the non-secret fields; must set the enabled flag. */
        void readFields(JSONObject item, R record);

        /** Writes the non-secret fields, including enabled and status. */
        void writeFields(JSONObject item, R record) throws JSONException;

        /** The stored names of the encrypted secret fields. */
        String[] secretFieldNames();

        /** The plaintext secret fields to encrypt for one record. */
        Map<String, String> secretFields(R record);

        /** Restores the decrypted secret fields onto one record. */
        void applySecrets(R record, Map<String, String> values);

        /** Clears an unreadable record's secret-bearing fields and marks it for reconnect. */
        void failClosed(R record);

        boolean enabled(R record);
    }

    private final SharedPreferences prefs;
    private final String key;
    private final Codec<R> codec;

    PushRecordStore(Context context, String prefsFile, String key, Codec<R> codec) {
        this.prefs = context.getSharedPreferences(prefsFile, Context.MODE_PRIVATE);
        this.key = key;
        this.codec = codec;
    }

    /**
     * Loads and decrypts records. Returns {@code null} while the key store is
     * temporarily unavailable so callers leave all stored state untouched.
     * Callers must hold their manager's lock.
     */
    Map<String, R> load() {
        Map<String, R> result = new HashMap<>();
        String raw = prefs.getString(key, null);
        if (raw == null || raw.isEmpty()) return result;
        boolean rewrite = false;
        try {
            JSONObject root = new JSONObject(raw);
            Iterator<String> keys = root.keys();
            while (keys.hasNext()) {
                String origin = keys.next();
                JSONObject item = root.optJSONObject(origin);
                if (item == null) continue;
                R record = codec.newRecord(origin);
                codec.readFields(item, record);
                PushSecretStore.Decoded decoded = PushSecretKey.decode(
                    storedSecretFields(item)
                );
                if (decoded.unavailable) return null;
                if (decoded.unreadable) {
                    rewrite = true;
                    if (!codec.enabled(record)) continue;
                    // Fail closed: clear the unreadable channel and keep the Space
                    // enabled so the next sync re-registers cleanly.
                    codec.failClosed(record);
                } else {
                    codec.applySecrets(record, decoded.values);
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
            save(result);
        }
        return result;
    }

    /**
     * Encrypts and stores the records. Returns {@code false} without writing
     * anything when encryption is temporarily unavailable; callers must not
     * report the change as saved. Callers must hold their manager's lock.
     */
    boolean save(Map<String, R> records) {
        JSONObject root = new JSONObject();
        try {
            for (Map.Entry<String, R> entry : records.entrySet()) {
                R record = entry.getValue();
                JSONObject item = new JSONObject();
                codec.writeFields(item, record);
                Map<String, String> encrypted = PushSecretKey.protect(
                    codec.secretFields(record)
                );
                if (encrypted == null) return false;
                for (Map.Entry<String, String> secret : encrypted.entrySet()) {
                    item.put(secret.getKey(), secret.getValue());
                }
                root.put(entry.getKey(), item);
            }
        } catch (JSONException ignored) {
            return false;
        }
        prefs.edit().putString(key, root.toString()).apply();
        return true;
    }

    private Map<String, String> storedSecretFields(JSONObject item) {
        Map<String, String> fields = new HashMap<>();
        for (String field : codec.secretFieldNames()) {
            fields.put(field, optNonEmpty(item, field));
        }
        return fields;
    }

    private static String optNonEmpty(JSONObject obj, String key) {
        String val = obj.optString(key, "");
        return val.isEmpty() ? null : val;
    }
}
