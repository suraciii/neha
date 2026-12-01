package ai.neha.android;

import android.content.Context;
import android.content.SharedPreferences;

/**
 * The one Space this install opens. The shell keeps the origin only; the page
 * an invitation named is used once and never saved, because a used invitation
 * must not become the app's entry point.
 */
final class SpaceStore {

    private static final String FILE = "neha.space";
    private static final String KEY_ORIGIN = "origin";

    private final SharedPreferences preferences;

    SpaceStore(Context context) {
        preferences = context.getSharedPreferences(FILE, Context.MODE_PRIVATE);
    }

    String origin() {
        String value = preferences.getString(KEY_ORIGIN, null);
        return value == null || value.isEmpty() ? null : value;
    }

    void saveOrigin(String origin) {
        preferences.edit().putString(KEY_ORIGIN, origin).apply();
    }
}
