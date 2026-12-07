package ai.neha.android;

import java.util.ArrayList;
import java.util.List;

/** The exactly-once completion list for one update check and its concurrent callers. */
final class UpdateCheckCallbacks {

    private final List<Runnable> callbacks = new ArrayList<>();

    void add(Runnable callback) {
        if (callback != null) callbacks.add(callback);
    }

    void finishAll() {
        List<Runnable> ready = new ArrayList<>(callbacks);
        callbacks.clear();
        for (Runnable callback : ready) {
            try {
                callback.run();
            } catch (RuntimeException ignored) {
                // A closed plugin call must not stop the other callers.
            }
        }
    }
}
