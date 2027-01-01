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

    /** The persisted Beta preference wins; a Beta build receives Beta by default. */
    static boolean receiveBeta(Boolean stored, boolean betaBuild) {
        return stored == null ? betaBuild : stored.booleanValue();
    }

    /**
     * The release channels that may check for updates. A Nightly build needs
     * the configured Nightly feed; without it the build fails closed and never
     * falls back to Release feeds.
     */
    static boolean supportsAutomaticUpdates(boolean debuggable, String channel, String nightlyFeedUrl) {
        if (debuggable) return false;
        if ("nightly".equals(channel)) {
            return nightlyFeedUrl != null && !nightlyFeedUrl.trim().isEmpty();
        }
        return "stable".equals(channel) || "beta".equals(channel);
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

    static boolean isNightlyTrack(String version) {
        return UpdateManifest.isNightlyVersion(version);
    }

    /** The compact target shown next to the app name: `#83` or `v2026.12.4`. */
    static String bannerTarget(String version) {
        if (version == null || version.isEmpty()) return "";
        if (UpdateManifest.isNightlyVersion(version)) {
            return "#" + UpdateManifest.nightlyRunOf(version);
        }
        return "v" + version;
    }

    static String appTarget(String version) {
        String target = bannerTarget(version);
        return target.isEmpty() ? "Neha" : "Neha " + target;
    }

    static String bannerText(String version, long bytes) {
        return appTarget(version) + " · " + formatSize(bytes);
    }

    static String bannerReadyText(String version) {
        return "✓ " + appTarget(version);
    }

    static long nextAutomaticCheckDelayMs(boolean busy, long nowMs, long lastCheckMs) {
        if (busy) return BUSY_CHECK_RETRY_MS;
        return Math.max(FIRST_CHECK_DELAY_MS, silentCheckDelayMs(nowMs, lastCheckMs));
    }

    static boolean shouldCheckSilently(long nowMs, long lastCheckMs) {
        if (lastCheckMs <= 0 || lastCheckMs > nowMs) return true;
        return nowMs - lastCheckMs >= CHECK_COOLDOWN_MS;
    }

    /**
     * A channel change reads a different release feed, so the silent-check
     * cooldown that belonged to the old preference must not swallow it.
     */
    static boolean shouldRunSilentCheck(
        boolean manual,
        boolean channelChanged,
        long nowMs,
        long lastCheckMs
    ) {
        return manual || channelChanged || shouldCheckSilently(nowMs, lastCheckMs);
    }

    static long silentCheckDelayMs(long nowMs, long lastCheckMs) {
        if (shouldCheckSilently(nowMs, lastCheckMs)) return 0;
        return CHECK_COOLDOWN_MS - (nowMs - lastCheckMs);
    }

    static boolean isDismissed(int versionCode, int dismissedVersionCode) {
        return versionCode == dismissedVersionCode;
    }

    /** A development or otherwise unsupported build never offers an update. */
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
     * resumed activity that still reports installing, left the foreground after the
     * confirmation started, has no session write in flight, and still has the
     * verified APK has something to offer again. A terminal receipt leaves the
     * installing state, so it also fails this test.
     */
    static boolean shouldRecoverInstallAfterResume(
        boolean awaitingSystemConfirm,
        boolean leftForegroundSinceConfirm,
        boolean sessionWriteInFlight,
        UpdateState state,
        boolean verifiedCache
    ) {
        return awaitingSystemConfirm
            && leftForegroundSinceConfirm
            && !sessionWriteInFlight
            && state == UpdateState.INSTALLING
            && verifiedCache;
    }

    /** A receipt applies only to the session this updater is currently running. */
    static boolean isCurrentInstallResult(int receiptSessionId, int currentSessionId) {
        return receiptSessionId >= 0 && receiptSessionId == currentSessionId;
    }

    /** Where an install receipt belongs: the live attempt, the persisted one, or nowhere. */
    enum InstallReceiptRoute {
        CURRENT,
        COMMITTED,
        STALE_COMMITTED,
        IGNORED
    }

    /**
     * Routes a receipt by its install session. A committed session can outlive the
     * Activity that created it, so its persisted id is still authoritative. When a
     * newer attempt is already live, or is being attempted and has no id yet, the
     * old committed result is stale: it may clean its own state but must not touch
     * that attempt or open its prompt.
     */
    static InstallReceiptRoute routeInstallReceipt(
        int receiptSession,
        int liveSession,
        boolean liveAttempting,
        int committedSession
    ) {
        if (receiptSession < 0) return InstallReceiptRoute.IGNORED;
        if (liveSession >= 0 && receiptSession == liveSession) return InstallReceiptRoute.CURRENT;
        if (committedSession >= 0 && receiptSession == committedSession) {
            return liveSession >= 0 || liveAttempting
                ? InstallReceiptRoute.STALE_COMMITTED
                : InstallReceiptRoute.COMMITTED;
        }
        return InstallReceiptRoute.IGNORED;
    }

    /**
     * A committed receipt may change the live instance only when no newer attempt is
     * writing, and the live instance either has no attempt or is that same session.
     */
    static boolean committedReceiptOwnsLive(int receiptSession, int liveSession, boolean liveInFlight) {
        if (liveInFlight) return false;
        return liveSession < 0 || liveSession == receiptSession;
    }

    /**
     * Cache cleanup for a committed receipt waits while a live attempt or download is
     * running, or while the live instance owns a different session. That protects the
     * new attempt's `.part` and the APK it is about to rename or install.
     */
    static boolean shouldDeferCommittedCacheCleanup(
        int receiptSession,
        int liveSession,
        boolean liveInFlight,
        boolean liveBusy
    ) {
        if (liveInFlight || liveBusy) return true;
        return liveSession >= 0 && liveSession != receiptSession;
    }

    /** What a receipt for a committed session that no live attempt owns must do. */
    enum CommittedReceiptAction {
        START_CONFIRMATION,
        KEEP_VERIFIED_APK,
        END_SESSION
    }

    static CommittedReceiptAction committedReceiptAction(boolean pendingUserAction, boolean aborted) {
        if (pendingUserAction) return CommittedReceiptAction.START_CONFIRMATION;
        if (aborted) return CommittedReceiptAction.KEEP_VERIFIED_APK;
        return CommittedReceiptAction.END_SESSION;
    }

    /**
     * A cancelled system prompt keeps the verified APK; the live instance returns to
     * Install. Returns null when a newer attempt owns the instance, so an old receipt
     * cannot rewrite its state.
     */
    static UpdateState afterCommittedAbort(
        int receiptSession,
        int liveSession,
        boolean liveInFlight,
        boolean verifiedCache
    ) {
        if (!committedReceiptOwnsLive(receiptSession, liveSession, liveInFlight)) return null;
        return verifiedCache ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
    }

    /** The events that can change whether our own update dialog stays closed. */
    enum InstallDialogEvent {
        USER_CLOSE,
        SYSTEM_PROMPT,
        NEW_ATTEMPT,
        TERMINAL_RESULT
    }

    /**
     * An explicit Close keeps our dialog closed across the system prompt. Only a new
     * attempt or a terminal result let the dialog appear again.
     */
    static boolean installDialogDismissed(boolean dismissed, InstallDialogEvent event) {
        switch (event) {
            case USER_CLOSE:
                return true;
            case NEW_ATTEMPT:
            case TERMINAL_RESULT:
                return false;
            case SYSTEM_PROMPT:
            default:
                return dismissed;
        }
    }

    /** The state and cache fact after a download stops, before the UI renders it. */
    static final class DownloadOutcome {
        final UpdateState state;
        final boolean cached;

        private DownloadOutcome(UpdateState state, boolean cached) {
            this.state = state;
            this.cached = cached;
        }
    }

    /**
     * A verified rename is always cached; a cancel after it stops at Install. Before
     * the rename there is no APK, so a cancellation returns to the available update.
     */
    static DownloadOutcome afterDownload(boolean cancelled, boolean verifiedRenameFinished) {
        if (!verifiedRenameFinished) return new DownloadOutcome(UpdateState.AVAILABLE, false);
        if (cancelled) return new DownloadOutcome(UpdateState.READY_TO_INSTALL, true);
        return new DownloadOutcome(UpdateState.VERIFYING, true);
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
        if (UpdateManifest.isNightlyVersion(version)) {
            return UpdateManifest.nightlyRunOf(version);
        }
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

    /** Removes only the receipt's own APK and partial file; other versions stay. */
    static void pruneReceipt(File directory, String version) {
        if (directory == null || version == null) return;
        new File(directory, apkName(version)).delete();
        new File(directory, partName(version)).delete();
    }

    /** A cached manifest may be cleared only when it names the receipt's version. */
    static boolean manifestBelongsToReceipt(String manifestVersion, String receiptVersion) {
        return receiptVersion != null && receiptVersion.equals(manifestVersion);
    }
}
