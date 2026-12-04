package ai.neha.android;

import android.content.Context;
import android.content.SharedPreferences;

/**
 * Persistent storage for the Spaces saved on this device.
 *
 * <p>The ordered list and its active origin live in one JSON string so the
 * plain-Java list owns migration, normalization, deduplication, and limits.
 * Reading through SharedPreferences on each call also lets the Activity's
 * canonical-local redirect and the plugin observe the same current value.
 */
final class SpaceStore {

    private static final String FILE = "neha.space";
    private static final String KEY_SPACES = "spaces";
    private static final String KEY_ORIGIN = "origin";

    private final SharedPreferences preferences;

    SpaceStore(Context context) {
        preferences = context.getSharedPreferences(FILE, Context.MODE_PRIVATE);
    }

    SpaceList spaces() {
        String saved = preferences.getString(KEY_SPACES, null);
        if (saved != null) {
            try {
                return SpaceList.fromJson(saved);
            } catch (IllegalArgumentException ignored) {
                // Fall through to the legacy value, or to an empty list when
                // there is nothing recoverable.
            }
        }
        SpaceList migrated = SpaceList.fromLegacy(preferences.getString(KEY_ORIGIN, null));
        save(migrated);
        return migrated;
    }

    boolean add(String address) {
        SpaceList list = spaces();
        if (!list.add(address)) return false;
        save(list);
        return true;
    }

    boolean switchTo(String origin) {
        SpaceList list = spaces();
        if (!list.switchTo(origin)) return false;
        save(list);
        return true;
    }

    boolean forget(String origin) {
        SpaceList list = spaces();
        if (!list.forget(origin)) return false;
        save(list);
        return true;
    }

    boolean replaceOrigin(String previous, String canonical) {
        SpaceList list = spaces();
        if (!list.replace(previous, canonical)) return false;
        save(list);
        return true;
    }

    private void save(SpaceList list) {
        preferences.edit()
            .putString(KEY_SPACES, list.toJson())
            .remove(KEY_ORIGIN)
            .apply();
    }
}
