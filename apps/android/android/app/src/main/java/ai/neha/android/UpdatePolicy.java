package ai.neha.android;

import java.io.File;
import java.util.Locale;

/** The small, deterministic rules shared by update checks and cache maintenance. */
final class UpdatePolicy {

    static final long CHECK_COOLDOWN_MS = 12L * 60L * 60L * 1000L;
    static final long FIRST_CHECK_DELAY_MS = 5000L;
    static final long BUSY_CHECK_RETRY_MS = 30000L;

    private UpdatePolicy() {
    }

    static boolean isBundledPagePath(String path) {
        return path == null || path.isEmpty() || "/".equals(path)
            || "/index.html".equals(path) || "/error.html".equals(path);
    }

    static boolean acceptsInstallResult(String ignoredAction, boolean hasStatusExtra) {
        // PackageInstaller receipts carry EXTRA_STATUS, not an Intent action.
        return hasStatusExtra;
    }

    static boolean shouldContinueAfterResume(boolean awaitingPermissionResult, boolean granted) {
        return awaitingPermissionResult && granted;
    }

    static boolean mergeManualCaller(boolean existing, boolean newCaller) {
        return existing || newCaller;
    }

    static boolean shouldWithdrawAvailable(boolean checkSucceeded, boolean latestHasCompatibleUpdate) {
        return checkSucceeded && !latestHasCompatibleUpdate;
    }

    static String formatSize(long bytes) {
        return String.format(Locale.US, "%.1f MB", bytes / (1024.0 * 1024.0));
    }

    static String bannerText(String version, long bytes) {
        return "Neha v" + version + " · " + formatSize(bytes);
    }

    static long nextAutomaticCheckDelayMs(boolean busy, long nowMs, long lastCheckMs) {
        if (busy) return BUSY_CHECK_RETRY_MS;
        return Math.max(FIRST_CHECK_DELAY_MS, silentCheckDelayMs(nowMs, lastCheckMs));
    }

    static boolean shouldCheckSilently(long nowMs, long lastCheckMs) {
        if (lastCheckMs <= 0 || lastCheckMs > nowMs) return true;
        return nowMs - lastCheckMs >= CHECK_COOLDOWN_MS;
    }

    static long silentCheckDelayMs(long nowMs, long lastCheckMs) {
        if (shouldCheckSilently(nowMs, lastCheckMs)) return 0;
        return CHECK_COOLDOWN_MS - (nowMs - lastCheckMs);
    }

    static boolean isDismissed(int versionCode, int dismissedVersionCode) {
        return versionCode == dismissedVersionCode;
    }

    /** A development, nightly, or otherwise unsupported build never offers an update. */
    static boolean shouldShowBanner(boolean supported, boolean spaceVisible, boolean hasUpdate, boolean dismissed) {
        return supported && spaceVisible && hasUpdate && !dismissed;
    }

    /** A saved manifest is restored only when this build may install that update. */
    static boolean shouldRestoreAvailable(boolean supported, boolean usable) {
        return supported && usable;
    }

    /**
     * Returns to Install when the system installer never reached a terminal result.
     *
     * <p>Android may block the confirmation activity of a background install. A
     * resumed activity that still reports installing has a verified APK to offer again.
     */
    static boolean shouldRecoverInstallAfterResume(
        boolean awaitingSystemConfirm,
        boolean installing,
        boolean verifiedCache
    ) {
        return awaitingSystemConfirm && installing && verifiedCache;
    }

    /**
     * After the verified rename, an uncancelled download continues to the installer;
     * a cancellation stops at the verified APK so the User can choose Install.
     */
    static boolean shouldAutoInstallAfterDownload(boolean downloadCancelled) {
        return !downloadCancelled;
    }

    /** Creates the update cache directory when Android reclaimed it. */
    static boolean ensureDirectory(File directory) {
        return directory != null && (directory.isDirectory() || directory.mkdirs() || directory.isDirectory());
    }

    static String apkName(String version) {
        return "Neha-" + version + "-release.apk";
    }

    static String partName(String version) {
        return apkName(version) + ".part";
    }

    static boolean isPartName(String name) {
        return name != null && name.endsWith(".part");
    }

    static boolean isApkName(String name) {
        return UpdateManifest.isApkName(name);
    }

    static int versionCodeOf(String name) {
        if (name == null) return -1;
        String candidate = name;
        if (candidate.endsWith(".part")) candidate = candidate.substring(0, candidate.length() - ".part".length());
        String version = UpdateManifest.versionInApkName(candidate);
        if (version == null) return -1;
        try {
            return UpdateManifest.versionCodeOf(version);
        } catch (IllegalArgumentException invalidOrTooLarge) {
            return -1;
        }
    }

    static boolean shouldClean(String name, int currentVersionCode) {
        if (isPartName(name)) return true;
        int cachedCode = versionCodeOf(name);
        return cachedCode >= 0 && cachedCode <= currentVersionCode;
    }

    static void clean(File directory, int currentVersionCode) {
        File[] files = directory.listFiles();
        if (files == null) return;
        for (File file : files) {
            if (file.isFile() && shouldClean(file.getName(), currentVersionCode)) file.delete();
        }
    }

    /** Keeps only the selected verified APK; partial and superseded downloads go away. */
    static void prune(File directory, String keepApkName) {
        File[] files = directory.listFiles();
        if (files == null) return;
        for (File file : files) {
            String name = file.getName();
            if (!file.isFile()) continue;
            if (isPartName(name) || (isApkName(name) && !name.equals(keepApkName))) file.delete();
        }
    }
}
