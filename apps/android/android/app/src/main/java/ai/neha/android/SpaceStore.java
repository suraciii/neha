package ai.neha.android;

import android.content.Context;
import android.content.SharedPreferences;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;

/**
 * Persistent storage for the Spaces saved on this device.
 *
 * <p>The ordered list and its active origin live in one JSON string so the
 * plain-Java list owns normalization, deduplication, and limits.
 * Every read-modify-write uses one process-wide lock because the plugin and the
 * Activity can reach this store from different threads.
 *
 * <p>A direct Space's pairing record, the session token and the dial target,
 * lives in a second private file, keyed by the Space's peer origin. It never
 * enters the saved list's JSON, which the chooser reads, and it is removed
 * with the Space.
 */
final class SpaceStore {

    private static final String FILE = "neha.space";
    private static final String KEY_SPACES = "spaces";
    private static final int MAX_JSON_LENGTH = 64 * 1024;
    private static final String DIRECT_FILE = "neha.direct";
    private static final String KEY_DIRECT = "records";
    private static final int MAX_DIRECT_JSON_LENGTH = 256 * 1024;
    private static final Object LOCK = new Object();

    private final SharedPreferences preferences;
    private final SharedPreferences directPreferences;

    SpaceStore(Context context) {
        preferences = context.getSharedPreferences(FILE, Context.MODE_PRIVATE);
        directPreferences = context.getSharedPreferences(DIRECT_FILE, Context.MODE_PRIVATE);
    }

    SpaceList spaces() {
        synchronized (LOCK) {
            return read();
        }
    }

    boolean contains(String address) {
        synchronized (LOCK) {
            return read().contains(address);
        }
    }

    String savedOrigin(String address) {
        synchronized (LOCK) {
            return read().savedOrigin(address);
        }
    }

    boolean add(String address) {
        synchronized (LOCK) {
            SpaceList list = read();
            if (!list.add(address)) return false;
            save(list);
            return true;
        }
    }

    String switchTo(String origin) {
        synchronized (LOCK) {
            SpaceList list = read();
            if (!list.switchTo(origin)) return null;
            save(list);
            return list.activeOrigin();
        }
    }

    boolean forget(String origin) {
        synchronized (LOCK) {
            SpaceList list = read();
            if (!list.forget(origin)) return false;
            save(list);
            return true;
        }
    }

    boolean replaceOrigin(String previous, String canonical) {
        synchronized (LOCK) {
            SpaceList list = read();
            if (!list.replace(previous, canonical)) return false;
            save(list);
            return true;
        }
    }

    boolean setBootstrap(String address, SpaceBootstrap bootstrap) {
        synchronized (LOCK) {
            SpaceList list = read();
            if (!list.setBootstrap(address, bootstrap)) return false;
            save(list);
            return true;
        }
    }

    boolean saveSpaceWithBootstrap(String address, SpaceBootstrap bootstrap) {
        synchronized (LOCK) {
            SpaceList list = read();
            if (!list.add(address)) return false;
            if (bootstrap != null) list.setBootstrap(address, bootstrap);
            save(list);
            return true;
        }
    }

    /**
     * Merges one deployment's catalog answer into the saved list under the
     * same lock every other read-modify-write uses.
     */
    boolean mergeCatalog(String rootOrigin, String json) {
        synchronized (LOCK) {
            SpaceList list = read();
            if (!SpaceCatalog.merge(list, rootOrigin, json)) return false;
            save(list);
            return true;
        }
    }

    /** The verified deployment roots this device may read a catalog from. */
    List<String> catalogRoots() {
        synchronized (LOCK) {
            return read().deploymentRoots();
        }
    }

    /** Saves a direct Space's display name without exposing its pairing record to the chooser. */
    boolean setDirect(String address, String name) {
        synchronized (LOCK) {
            SpaceList list = read();
            if (!list.setDirect(address, name)) return false;
            save(list);
            return true;
        }
    }

    /** The pairing record of a direct Space, or null. */
    DirectRecord directRecord(String peerOrigin) {
        synchronized (LOCK) {
            return readDirect().get(normalize(peerOrigin));
        }
    }

    /** The peer origins of every direct Space this device holds a record for. */
    List<String> directOrigins() {
        synchronized (LOCK) {
            return new ArrayList<>(readDirect().keySet());
        }
    }

    /** Whether a direct Space's record is saved, regardless of the list. */
    boolean hasDirectRecord(String peerOrigin) {
        synchronized (LOCK) {
            return readDirect().containsKey(normalize(peerOrigin));
        }
    }

    /** Saves or replaces one direct Space's record; the record names the key. */
    boolean saveDirectRecord(DirectRecord record) {
        if (record == null) return false;
        synchronized (LOCK) {
            Map<String, DirectRecord> records = readDirect();
            records.put(record.peerOrigin(), record);
            return writeDirect(records);
        }
    }

    /** Updates an existing direct record without resurrecting a forgotten one. */
    boolean replaceDirectRecord(DirectRecord record) {
        if (record == null) return false;
        synchronized (LOCK) {
            Map<String, DirectRecord> records = readDirect();
            if (!records.containsKey(record.peerOrigin())) return false;
            records.put(record.peerOrigin(), record);
            return writeDirect(records);
        }
    }

    /** Removes one direct Space's record; whether there was one. */
    boolean forgetDirectRecord(String peerOrigin) {
        synchronized (LOCK) {
            Map<String, DirectRecord> records = readDirect();
            if (records.remove(normalize(peerOrigin)) == null) return false;
            return writeDirect(records);
        }
    }

    /** Drops every direct record whose Space is no longer saved. */
    boolean pruneDirectRecords() {
        synchronized (LOCK) {
            SpaceList stored = readSaved();
            if (stored == null) {
                // A damaged/oversized/non-string Space list is not an empty
                // list: keep every direct pairing for repair instead of
                // cascading the damage into neha.direct.
                return false;
            }
            Map<String, DirectRecord> records = readDirect();
            boolean changed = records.keySet().retainAll(stored.origins());
            if (changed) writeDirect(records);
            return changed;
        }
    }

    private SpaceList read() {
        SpaceList stored = readSaved();
        return stored == null ? new SpaceList() : stored;
    }

    /** The stored list; null when damaged/unreadable, empty when absent. */
    private SpaceList readSaved() {
        Object value;
        boolean present;
        try {
            present = preferences.contains(KEY_SPACES);
            value = present ? preferences.getAll().get(KEY_SPACES) : null;
        } catch (RuntimeException unreadable) {
            return null;
        }
        return SpaceStoreRead.decode(value, present, MAX_JSON_LENGTH);
    }

    /** Records keyed by peer origin; a damaged file reads as none. */
    private Map<String, DirectRecord> readDirect() {
        String saved;
        try {
            saved = directPreferences.getString(KEY_DIRECT, null);
        } catch (ClassCastException ignored) {
            return new java.util.LinkedHashMap<>();
        }
        if (saved == null || saved.length() > MAX_DIRECT_JSON_LENGTH) return new java.util.LinkedHashMap<>();
        Map<String, DirectRecord> records = new java.util.LinkedHashMap<>();
        try {
            Map<String, Object> parsed = JsonValues.parseObject(saved);
            for (Map.Entry<String, Object> entry : parsed.entrySet()) {
                if (!(entry.getValue() instanceof String)) continue;
                try {
                    DirectRecord record = DirectRecord.fromJson((String) entry.getValue());
                    if (entry.getKey().equals(record.peerOrigin())) records.put(entry.getKey(), record);
                } catch (IllegalArgumentException ignored) {
                    // Ignore a damaged record rather than losing the others.
                }
            }
        } catch (IllegalArgumentException ignored) {
            // A damaged value reads as no records rather than crashing on launch.
        }
        return records;
    }

    private boolean writeDirect(Map<String, DirectRecord> records) {
        StringBuilder json = new StringBuilder("{");
        boolean first = true;
        for (Map.Entry<String, DirectRecord> entry : records.entrySet()) {
            if (!first) json.append(',');
            first = false;
            JsonValues.quote(json, entry.getKey());
            json.append(':');
            JsonValues.quote(json, entry.getValue().toJson());
        }
        return directPreferences.edit().putString(KEY_DIRECT, json.append('}').toString()).commit();
    }

    private void save(SpaceList list) {
        preferences.edit().putString(KEY_SPACES, list.toJson()).apply();
    }

    private static String normalize(String address) {
        return SpaceAddress.parse(address).origin();
    }
}
