package ai.neha.android;

import android.content.Context;
import android.content.SharedPreferences;
import java.util.List;

/**
 * Persistent storage for the Spaces saved on this device.
 *
 * <p>The ordered list and its active origin live in one JSON string so the
 * plain-Java list owns migration, normalization, deduplication, and limits.
 * Every read-modify-write uses one process-wide lock because the plugin and the
 * Activity can reach this store from different threads.
 */
final class SpaceStore {

    private static final String FILE = "neha.space";
    private static final String KEY_SPACES = "spaces";
    private static final String KEY_ORIGIN = "origin";
    private static final int MAX_JSON_LENGTH = 64 * 1024;
    private static final Object LOCK = new Object();

    private final SharedPreferences preferences;

    SpaceStore(Context context) {
        preferences = context.getSharedPreferences(FILE, Context.MODE_PRIVATE);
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

    private SpaceList read() {
        String saved = safeString(KEY_SPACES);
        if (saved != null && saved.length() <= MAX_JSON_LENGTH) {
            try {
                return SpaceList.fromJson(saved);
            } catch (IllegalArgumentException ignored) {
                // Fall through to the legacy value, or to an empty list when
                // there is nothing recoverable.
            }
        }
        SpaceList migrated = SpaceList.fromLegacy(safeString(KEY_ORIGIN));
        save(migrated);
        return migrated;
    }

    private String safeString(String key) {
        try {
            return preferences.getString(key, null);
        } catch (ClassCastException ignored) {
            // Another value may have occupied the key in an older or damaged
            // install. Treat it as absent rather than crashing on launch.
            return null;
        }
    }

    private void save(SpaceList list) {
        preferences.edit()
            .putString(KEY_SPACES, list.toJson())
            .remove(KEY_ORIGIN)
            .apply();
    }
}
