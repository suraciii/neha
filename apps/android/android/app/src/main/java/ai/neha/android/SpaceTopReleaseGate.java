package ai.neha.android;

/**
 * Pure-Java state machine for releasing the Space WebView top edge.
 *
 * <p>The Space container starts on the native top inset. A supported WebView
 * (M144+) releases the top edge only after a probe confirms a resolved page
 * theme and a non-empty {@code --safe-top} declaration. Missing theme or
 * {@code --safe-top} before release never locks the fallback: production
 * builds activate the main stylesheet (which defines {@code --safe-top}) after
 * the first frame, and a page that never defines it simply stays on the native
 * top inset. Once the edge has been released, a missing theme/declaration or
 * two consecutive failed {@code --safe-top} confirmations after the WebView
 * received a real top inset locks the native fallback for the rest of the
 * document.
 */
final class SpaceTopReleaseGate {

    enum Action {
        NONE,
        ENABLE_RELEASE,
        SCHEDULE_RECHECK,
        FALLBACK
    }

    private boolean supported;
    private boolean releaseEnabled;
    private boolean fallbackLocked;
    private int topInsetPx;
    private int invalidSafeTopProbes;
    private int generation;

    boolean setSupported(boolean supported) {
        if (this.supported == supported) return false;
        this.supported = supported;
        if (!supported) {
            releaseEnabled = false;
            fallbackLocked = false;
            topInsetPx = 0;
        }
        invalidSafeTopProbes = 0;
        generation++;
        return true;
    }

    boolean isReleaseActive() {
        return supported && releaseEnabled && !fallbackLocked;
    }

    boolean isFallbackLocked() {
        return fallbackLocked;
    }

    int generation() {
        return generation;
    }

    boolean isCurrentGeneration(int expectedGeneration) {
        return expectedGeneration == generation;
    }

    /**
     * Starts a new document on the native top inset. Any in-flight probe from
     * the previous document is invalidated.
     */
    void onDocumentStarted() {
        releaseEnabled = false;
        fallbackLocked = false;
        topInsetPx = 0;
        invalidSafeTopProbes = 0;
        generation++;
    }

    /**
     * Records the top inset actually handed to the WebView. A change resets
     * the failure count and invalidates probes issued against the old inset.
     */
    boolean noteTopInset(int topInsetPx) {
        int normalized = Math.max(0, topInsetPx);
        if (normalized == this.topInsetPx) return false;
        this.topInsetPx = normalized;
        invalidSafeTopProbes = 0;
        generation++;
        return true;
    }

    Action onProbe(
        int expectedGeneration,
        SurfaceThemePolicy.PageProbe probe,
        boolean pageFinished
    ) {
        if (expectedGeneration != generation) return Action.NONE;
        if (probe == null) {
            if (pageFinished && isReleaseActive() && topInsetPx > 0) {
                lockFallback();
                return Action.FALLBACK;
            }
            return Action.NONE;
        }
        if (!supported || fallbackLocked) return Action.NONE;
        if (!releaseEnabled) {
            if (SurfaceThemePolicy.allowsTopRelease(0, probe)) {
                releaseEnabled = true;
                invalidSafeTopProbes = 0;
                generation++;
                return Action.ENABLE_RELEASE;
            }
            return Action.NONE;
        }
        if (!SurfaceThemePolicy.allowsTopRelease(0, probe)) {
            lockFallback();
            return Action.FALLBACK;
        }
        if (!SurfaceThemePolicy.isSafeTopReadingValid(topInsetPx, probe.safeTopCss)) {
            invalidSafeTopProbes++;
            if (invalidSafeTopProbes >= 2) {
                lockFallback();
                return Action.FALLBACK;
            }
            generation++;
            return Action.SCHEDULE_RECHECK;
        }
        invalidSafeTopProbes = 0;
        return Action.NONE;
    }

    private void lockFallback() {
        fallbackLocked = true;
        releaseEnabled = false;
        invalidSafeTopProbes = 0;
        generation++;
    }
}
