package ai.neha.android;

import java.util.Locale;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Pure-Java state machine for {@link AppUpdater}.
 *
 * <p>Owns update check generations, channel-switch invalidation, download
 * progress and cancellation races, permission/install session transitions,
 * resume recovery after a blocked system prompt, and deferred receipt cache
 * cleanup so every transition can be unit-tested without Android.
 */
final class AppUpdaterState {

    enum CheckAction {
        DESTROYED,
        UNSUPPORTED,
        JOIN_IN_FLIGHT,
        BUSY,
        DEFER_COOLDOWN,
        START
    }

    static final class CheckDecision {
        final CheckAction action;
        final int generation;
        final long retryDelayMs;

        private CheckDecision(CheckAction action, int generation, long retryDelayMs) {
            this.action = action;
            this.generation = generation;
            this.retryDelayMs = retryDelayMs;
        }
    }

    enum ChannelSwitchOutcome {
        IGNORED,
        SWITCHED,
        SWITCHED_CANCELLED_CHECK
    }

    enum CheckResultEffect {
        STALE,
        APPLIED,
        APPLIED_CLEAR_AVAILABLE
    }

    enum StartUpdateAction {
        IGNORED,
        CHECK_MANUAL,
        SHOW_DIALOG,
        CONTINUE_INSTALL,
        BEGIN_DOWNLOAD
    }

    enum CancelDownloadResult {
        IGNORED,
        CANCELLED_FIRST,
        CANCELLED_AGAIN
    }

    enum ContinueInstallAction {
        IGNORED,
        REQUEST_PERMISSION,
        START_SESSION
    }

    enum ResumeAction {
        NONE,
        CONTINUE_INSTALL,
        RECOVERED_TO_READY
    }

    enum PendingActionEffect {
        IGNORED,
        PROMPT_STARTED,
        PROMPT_FAILED
    }

    enum InstallOutcome {
        SUCCESS,
        ABORTED,
        CONFLICT,
        STORAGE_FAILURE,
        OTHER_FAILURE
    }

    enum TerminalResultEffect {
        IGNORED,
        SUCCESS_CLEAR,
        ABORTED_READY,
        CONFLICT_CLEAR,
        ERROR
    }

    private final UpdateDialogLifecycle dialogLifecycle = new UpdateDialogLifecycle();
    private final AtomicInteger checkGeneration = new AtomicInteger();

    private volatile UpdateState state = UpdateState.IDLE;
    private volatile UpdateManifest available;
    private volatile boolean cached;
    private volatile UpdateFailure failure;
    private boolean checkHasManualCaller;
    private volatile int progress;
    private volatile boolean downloadCancelled;
    private volatile boolean destroyed;
    private boolean channelChanged;
    private boolean spaceVisible;
    private boolean nightlyTrack;
    private boolean awaitingPermissionResult;
    private volatile boolean foreground;
    private volatile boolean leftForegroundSinceConfirm;
    private volatile boolean sessionInFlight;
    private volatile int currentSessionId = -1;
    private volatile boolean awaitingSystemConfirm;
    private boolean installDialogDismissed;
    private String deferredCleanupVersion;

    UpdateState state() {
        return state;
    }

    String stateName() {
        return state.name().toLowerCase(Locale.ROOT);
    }

    UpdateManifest available() {
        return available;
    }

    String availableVersion() {
        UpdateManifest manifest = available;
        return manifest == null ? null : manifest.version();
    }

    int availableVersionCode() {
        UpdateManifest manifest = available;
        return manifest == null ? 0 : manifest.versionCode();
    }

    long availableSize() {
        UpdateManifest manifest = available;
        return manifest == null ? 0 : manifest.size();
    }

    boolean isCached() {
        return cached;
    }

    UpdateFailure failure() {
        return failure;
    }

    String failureName() {
        UpdateFailure current = failure;
        return current == null ? "" : current.name().toLowerCase(Locale.ROOT);
    }

    int progress() {
        return progress;
    }

    boolean isDownloadCancelled() {
        return downloadCancelled;
    }

    boolean isDestroyed() {
        return destroyed;
    }

    boolean isSpaceVisible() {
        return spaceVisible;
    }

    void setSpaceVisible(boolean visible) {
        if (!destroyed) spaceVisible = visible;
    }

    void setNightlyTrack(boolean nightly) {
        nightlyTrack = nightly;
    }

    boolean isSessionInFlight() {
        return sessionInFlight;
    }

    void clearSessionInFlight() {
        sessionInFlight = false;
    }

    int currentSessionId() {
        return currentSessionId;
    }

    void setCurrentSessionId(int sessionId) {
        currentSessionId = sessionId;
    }

    int checkGeneration() {
        return checkGeneration.get();
    }

    boolean isCurrentGeneration(int generation) {
        return !destroyed && generation == checkGeneration.get();
    }

    UpdateDialogLifecycle dialogLifecycle() {
        return dialogLifecycle;
    }

    boolean isBusy() {
        return state == UpdateState.DOWNLOADING
            || state == UpdateState.VERIFYING
            || state == UpdateState.PERMISSION_REQUIRED
            || state == UpdateState.INSTALLING;
    }

    boolean shouldAbandonInstallWrite(int attemptId) {
        return destroyed
            || state != UpdateState.INSTALLING
            || !UpdatePolicy.isCurrentInstallResult(attemptId, currentSessionId);
    }

    CheckDecision beginCheck(boolean manual, boolean supported, long nowMs, long lastCheckMs) {
        if (destroyed) return new CheckDecision(CheckAction.DESTROYED, -1, 0);
        if (!supported) {
            state = UpdateState.ERROR;
            failure = UpdateFailure.UNSUPPORTED;
            return new CheckDecision(CheckAction.UNSUPPORTED, -1, 0);
        }
        if (state == UpdateState.CHECKING) {
            checkHasManualCaller = UpdatePolicy.mergeManualCaller(checkHasManualCaller, manual);
            return new CheckDecision(CheckAction.JOIN_IN_FLIGHT, checkGeneration.get(), 0);
        }
        if (isBusy()) {
            return new CheckDecision(CheckAction.BUSY, -1, UpdatePolicy.BUSY_CHECK_RETRY_MS);
        }
        if (!UpdatePolicy.shouldRunSilentCheck(manual, channelChanged, nowMs, lastCheckMs)) {
            return new CheckDecision(
                CheckAction.DEFER_COOLDOWN,
                -1,
                UpdatePolicy.nextAutomaticCheckDelayMs(false, nowMs, lastCheckMs)
            );
        }
        int generation = checkGeneration.incrementAndGet();
        checkHasManualCaller = manual;
        channelChanged = false;
        state = UpdateState.CHECKING;
        failure = null;
        progress = 0;
        return new CheckDecision(CheckAction.START, generation, 0);
    }

    ChannelSwitchOutcome onChannelSwitched() {
        if (destroyed || isBusy()) return ChannelSwitchOutcome.IGNORED;
        checkGeneration.incrementAndGet();
        boolean wasChecking = state == UpdateState.CHECKING;
        channelChanged = true;
        available = null;
        cached = false;
        state = UpdateState.IDLE;
        progress = 0;
        failure = null;
        if (wasChecking) {
            checkHasManualCaller = false;
            return ChannelSwitchOutcome.SWITCHED_CANCELLED_CHECK;
        }
        return ChannelSwitchOutcome.SWITCHED;
    }

    CheckResultEffect onCheckWithoutUpdate(int generation) {
        if (!isCurrentGeneration(generation)) return CheckResultEffect.STALE;
        boolean manual = checkHasManualCaller;
        checkHasManualCaller = false;
        boolean clear = UpdatePolicy.shouldWithdrawAvailable(true, false);
        if (clear) {
            available = null;
            cached = false;
        }
        state = manual ? UpdateState.UP_TO_DATE : UpdateState.IDLE;
        failure = null;
        return clear ? CheckResultEffect.APPLIED_CLEAR_AVAILABLE : CheckResultEffect.APPLIED;
    }

    CheckResultEffect onCheckIncompatible(int generation) {
        if (!isCurrentGeneration(generation)) return CheckResultEffect.STALE;
        boolean manual = checkHasManualCaller;
        checkHasManualCaller = false;
        boolean clear = UpdatePolicy.shouldWithdrawAvailable(true, false);
        if (clear) {
            available = null;
            cached = false;
        }
        if (manual) {
            state = UpdateState.ERROR;
            failure = UpdateFailure.INCOMPATIBLE;
        } else {
            state = UpdateState.IDLE;
        }
        return clear ? CheckResultEffect.APPLIED_CLEAR_AVAILABLE : CheckResultEffect.APPLIED;
    }

    CheckResultEffect onCheckFailure(int generation) {
        if (!isCurrentGeneration(generation)) return CheckResultEffect.STALE;
        boolean manual = checkHasManualCaller;
        checkHasManualCaller = false;
        failure = UpdateFailure.CHECK;
        boolean clear = UpdatePolicy.shouldWithdrawAvailable(false, false);
        if (clear) {
            available = null;
            cached = false;
        }
        if (manual) {
            state = UpdateState.ERROR;
        } else if (available == null) {
            state = UpdateState.IDLE;
        } else {
            state = cached ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
        }
        return clear ? CheckResultEffect.APPLIED_CLEAR_AVAILABLE : CheckResultEffect.APPLIED;
    }

    boolean onCheckAvailable(int generation, UpdateManifest manifest, boolean validCache) {
        if (!isCurrentGeneration(generation) || manifest == null) return false;
        checkHasManualCaller = false;
        available = manifest;
        cached = validCache;
        state = validCache ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
        failure = null;
        return true;
    }

    boolean onCacheRestored(int generation, UpdateManifest manifest, boolean validCache) {
        if (!isCurrentGeneration(generation)) return false;
        if (manifest != null) {
            available = manifest;
            cached = validCache;
            if (state == UpdateState.IDLE) {
                state = validCache ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
            }
        }
        return true;
    }

    StartUpdateAction startUpdate(boolean supported) {
        if (destroyed) return StartUpdateAction.IGNORED;
        if (!supported) return StartUpdateAction.CHECK_MANUAL;
        if (state == UpdateState.CHECKING) {
            return StartUpdateAction.SHOW_DIALOG;
        }
        if (isBusy()) {
            dialogLifecycle.request();
            return StartUpdateAction.SHOW_DIALOG;
        }
        if (available == null) return StartUpdateAction.CHECK_MANUAL;
        dialogLifecycle.request();
        return cached ? StartUpdateAction.CONTINUE_INSTALL : StartUpdateAction.BEGIN_DOWNLOAD;
    }

    UpdateManifest beginDownload() {
        UpdateManifest manifest = available;
        if (manifest == null || destroyed) return null;
        state = UpdateState.DOWNLOADING;
        failure = null;
        progress = 0;
        downloadCancelled = false;
        dialogLifecycle.request();
        return manifest;
    }

    void prepareRetryDownload() {
        if (failure == UpdateFailure.VERIFY || failure == UpdateFailure.DOWNLOAD) cached = false;
    }

    boolean updateDownloadProgress(long downloadedBytes, long totalBytes) {
        if (totalBytes <= 0) return false;
        int percent = (int) Math.min(100L, downloadedBytes * 100L / totalBytes);
        if (percent == progress) return false;
        progress = percent;
        return true;
    }

    CancelDownloadResult cancelDownload() {
        if (state != UpdateState.DOWNLOADING) return CancelDownloadResult.IGNORED;
        boolean firstCancel = !downloadCancelled;
        downloadCancelled = true;
        dialogLifecycle.close();
        return firstCancel ? CancelDownloadResult.CANCELLED_FIRST : CancelDownloadResult.CANCELLED_AGAIN;
    }

    /** Applies verified download completion; returns whether install should continue immediately. */
    boolean onDownloadVerifiedRename() {
        if (destroyed) return false;
        UpdatePolicy.DownloadOutcome outcome = UpdatePolicy.afterDownload(downloadCancelled, true);
        cached = outcome.cached;
        progress = 100;
        state = outcome.state;
        failure = null;
        return outcome.state == UpdateState.VERIFYING;
    }

    boolean onDownloadCancelled() {
        if (destroyed) return false;
        UpdatePolicy.DownloadOutcome outcome = UpdatePolicy.afterDownload(true, false);
        cached = outcome.cached;
        state = outcome.state;
        failure = null;
        progress = 0;
        return true;
    }

    boolean onDownloadFailed(UpdateFailure reason) {
        if (destroyed) return false;
        cached = false;
        state = UpdateState.ERROR;
        failure = reason;
        progress = 0;
        return true;
    }

    ContinueInstallAction beginInstall(boolean hasPermission) {
        if (available == null || !cached || destroyed) return ContinueInstallAction.IGNORED;
        if (!hasPermission) {
            awaitingPermissionResult = false;
            failure = null;
            state = UpdateState.PERMISSION_REQUIRED;
            dialogLifecycle.request();
            return ContinueInstallAction.REQUEST_PERMISSION;
        }
        state = UpdateState.INSTALLING;
        sessionInFlight = true;
        currentSessionId = -1;
        awaitingSystemConfirm = false;
        leftForegroundSinceConfirm = false;
        installDialogDismissed = UpdatePolicy.installDialogDismissed(
            installDialogDismissed,
            UpdatePolicy.InstallDialogEvent.NEW_ATTEMPT
        );
        failure = null;
        dialogLifecycle.request();
        return ContinueInstallAction.START_SESSION;
    }

    ResumeAction onResume(boolean hasInstallPermission) {
        foreground = true;
        if (UpdatePolicy.shouldContinueAfterResume(awaitingPermissionResult, hasInstallPermission)) {
            awaitingPermissionResult = false;
            return ResumeAction.CONTINUE_INSTALL;
        }
        if (
            UpdatePolicy.shouldRecoverInstallAfterResume(
                awaitingSystemConfirm,
                leftForegroundSinceConfirm,
                sessionInFlight,
                state,
                cached
            )
        ) {
            boolean reopenDialog = !installDialogDismissed;
            awaitingSystemConfirm = false;
            leftForegroundSinceConfirm = false;
            state = UpdateState.READY_TO_INSTALL;
            failure = null;
            if (reopenDialog) dialogLifecycle.request();
            return ResumeAction.RECOVERED_TO_READY;
        }
        return ResumeAction.NONE;
    }

    void onPause() {
        foreground = false;
        if (awaitingSystemConfirm) leftForegroundSinceConfirm = true;
    }

    PendingActionEffect onInstallPendingUserAction(int sessionId, boolean promptLaunched) {
        if (destroyed || !UpdatePolicy.isCurrentInstallResult(sessionId, currentSessionId)) {
            return PendingActionEffect.IGNORED;
        }
        sessionInFlight = false;
        installDialogDismissed = UpdatePolicy.installDialogDismissed(
            installDialogDismissed,
            UpdatePolicy.InstallDialogEvent.SYSTEM_PROMPT
        );
        if (!promptLaunched) {
            awaitingSystemConfirm = false;
            leftForegroundSinceConfirm = false;
            currentSessionId = -1;
            state = UpdateState.ERROR;
            failure = UpdateFailure.INSTALL;
            return PendingActionEffect.PROMPT_FAILED;
        }
        awaitingSystemConfirm = true;
        leftForegroundSinceConfirm = !foreground;
        return PendingActionEffect.PROMPT_STARTED;
    }

    TerminalResultEffect onTerminalInstallResult(int sessionId, InstallOutcome outcome) {
        if (destroyed || !UpdatePolicy.isCurrentInstallResult(sessionId, currentSessionId)) {
            return TerminalResultEffect.IGNORED;
        }
        sessionInFlight = false;
        awaitingSystemConfirm = false;
        leftForegroundSinceConfirm = false;
        currentSessionId = -1;
        installDialogDismissed = UpdatePolicy.installDialogDismissed(
            installDialogDismissed,
            UpdatePolicy.InstallDialogEvent.TERMINAL_RESULT
        );
        switch (outcome) {
            case SUCCESS:
                available = null;
                cached = false;
                state = UpdateState.IDLE;
                failure = null;
                dialogLifecycle.close();
                return TerminalResultEffect.SUCCESS_CLEAR;
            case ABORTED:
                state = UpdateState.READY_TO_INSTALL;
                failure = null;
                return TerminalResultEffect.ABORTED_READY;
            case CONFLICT:
                cached = false;
                available = null;
                state = UpdateState.ERROR;
                failure = UpdateFailure.CONFLICT;
                return TerminalResultEffect.CONFLICT_CLEAR;
            case STORAGE_FAILURE:
                state = UpdateState.ERROR;
                failure = UpdateFailure.STORAGE;
                return TerminalResultEffect.ERROR;
            case OTHER_FAILURE:
            default:
                state = UpdateState.ERROR;
                failure = UpdateFailure.INSTALL;
                return TerminalResultEffect.ERROR;
        }
    }

    boolean onInstallFailed(UpdateFailure reason) {
        if (destroyed) return false;
        if (reason == UpdateFailure.VERIFY) cached = false;
        sessionInFlight = false;
        currentSessionId = -1;
        awaitingSystemConfirm = false;
        leftForegroundSinceConfirm = false;
        installDialogDismissed = UpdatePolicy.installDialogDismissed(
            installDialogDismissed,
            UpdatePolicy.InstallDialogEvent.TERMINAL_RESULT
        );
        state = UpdateState.ERROR;
        failure = reason;
        return true;
    }

    boolean onInstallCacheMissing() {
        if (destroyed) return false;
        sessionInFlight = false;
        currentSessionId = -1;
        awaitingSystemConfirm = false;
        leftForegroundSinceConfirm = false;
        installDialogDismissed = UpdatePolicy.installDialogDismissed(
            installDialogDismissed,
            UpdatePolicy.InstallDialogEvent.TERMINAL_RESULT
        );
        cached = false;
        state = UpdateState.AVAILABLE;
        failure = null;
        return true;
    }

    boolean onAbortInstallWrite() {
        sessionInFlight = false;
        currentSessionId = -1;
        if (destroyed) return false;
        if (state == UpdateState.INSTALLING) {
            awaitingSystemConfirm = false;
            leftForegroundSinceConfirm = false;
            failure = null;
            state = cached ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
            return true;
        }
        return false;
    }

    void onOpenInstallSettingsSucceeded() {
        awaitingPermissionResult = true;
    }

    void onOpenInstallSettingsFailed() {
        awaitingPermissionResult = false;
        state = UpdateState.ERROR;
        failure = UpdateFailure.PERMISSION;
    }

    void onCancelPermissionPrompt() {
        awaitingPermissionResult = false;
        state = cached ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
        dialogLifecycle.close();
    }

    void onUserCloseDialog() {
        if (state == UpdateState.INSTALLING) {
            installDialogDismissed = UpdatePolicy.installDialogDismissed(
                installDialogDismissed,
                UpdatePolicy.InstallDialogEvent.USER_CLOSE
            );
        }
        dialogLifecycle.close();
    }

    void onRetryPermissionFromError() {
        state = UpdateState.PERMISSION_REQUIRED;
    }

    void onCommittedReceiptOwned() {
        installDialogDismissed = UpdatePolicy.installDialogDismissed(
            installDialogDismissed,
            UpdatePolicy.InstallDialogEvent.TERMINAL_RESULT
        );
    }

    void onCommittedTerminalOwned(InstallOutcome outcome) {
        switch (outcome) {
            case SUCCESS:
                available = null;
                cached = false;
                state = UpdateState.IDLE;
                failure = null;
                dialogLifecycle.close();
                break;
            case CONFLICT:
                cached = false;
                available = null;
                state = UpdateState.ERROR;
                failure = UpdateFailure.CONFLICT;
                break;
            case STORAGE_FAILURE:
                state = UpdateState.ERROR;
                failure = UpdateFailure.STORAGE;
                break;
            case OTHER_FAILURE:
            case ABORTED:
            default:
                state = UpdateState.ERROR;
                failure = UpdateFailure.INSTALL;
                break;
        }
    }

    boolean onCommittedAbortChecked(int sessionId, UpdateManifest manifest, boolean validCache) {
        if (destroyed || available != manifest) return false;
        UpdateState next = UpdatePolicy.afterCommittedAbort(
            sessionId,
            currentSessionId,
            sessionInFlight,
            validCache
        );
        if (next == null) return false;
        cached = validCache;
        state = next;
        failure = null;
        return true;
    }

    void deferCleanup(String version) {
        if (version != null) deferredCleanupVersion = version;
    }

    /** Returns the deferred version to prune, or null when nothing should be deleted. */
    String consumeDeferredCleanupVersion() {
        String version = deferredCleanupVersion;
        if (version == null) return null;
        deferredCleanupVersion = null;
        String liveVersion = available == null ? null : available.version();
        return version.equals(liveVersion) ? null : version;
    }

    String releasesUrl() {
        if (nightlyTrack) return UpdateManifest.nightlyInstallUrl();
        UpdateManifest manifest = available;
        boolean list = manifest == null
            || failure == UpdateFailure.CONFLICT
            || failure == UpdateFailure.UNSUPPORTED;
        return list ? UpdateManifest.releasesPageUrl() : UpdateManifest.releasePageUrl(manifest.version());
    }

    void destroy() {
        destroyed = true;
        awaitingPermissionResult = false;
        sessionInFlight = false;
        awaitingSystemConfirm = false;
        leftForegroundSinceConfirm = false;
        installDialogDismissed = false;
        currentSessionId = -1;
        downloadCancelled = true;
    }
}
