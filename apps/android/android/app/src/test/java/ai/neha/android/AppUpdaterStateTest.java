package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class AppUpdaterStateTest {

    private static final String SHA =
        "7094354201f0abe57a4adf91304ba7ab94becbd093ecab06312194a9a59641d0";

    private static UpdateManifest manifest(String version, long size) {
        int code = UpdateManifest.versionCodeOf(version);
        return UpdateManifest.parse(
            "{\"version\":\"" + version + "\","
                + "\"versionCode\":" + code + ","
                + "\"minSdk\":24,"
                + "\"apk\":\"Neha-" + version + "-release.apk\","
                + "\"size\":" + size + ","
                + "\"sha256\":\"" + SHA + "\"}"
        );
    }

    @Test
    public void silentAndManualChecksHandleCooldownJoiningAndGenerationInvalidation() {
        AppUpdaterState state = new AppUpdaterState();
        long now = 9_000_000_000L;
        long recent = now - 60_000L;

        // Silent check inside cooldown defers.
        AppUpdaterState.CheckDecision deferred = state.beginCheck(false, true, now, recent);
        assertEquals(AppUpdaterState.CheckAction.DEFER_COOLDOWN, deferred.action);
        assertEquals(UpdatePolicy.CHECK_COOLDOWN_MS - 60_000L, deferred.retryDelayMs);
        assertEquals(UpdateState.IDLE, state.state());

        // Silent check past cooldown starts.
        AppUpdaterState.CheckDecision started = state.beginCheck(false, true, now, 0);
        assertEquals(AppUpdaterState.CheckAction.START, started.action);
        assertEquals(UpdateState.CHECKING, state.state());
        assertFalse(state.dialogLifecycle().isRequested());

        // A manual caller joining an in-flight silent check upgrades it, but the
        // panel owns the checking feedback and no native dialog is requested.
        AppUpdaterState.CheckDecision joined = state.beginCheck(true, true, now, now);
        assertEquals(AppUpdaterState.CheckAction.JOIN_IN_FLIGHT, joined.action);
        assertEquals(started.generation, joined.generation);
        assertFalse(state.dialogLifecycle().isRequested());

        // Completing without update transitions to UP_TO_DATE because a manual caller joined.
        assertEquals(
            AppUpdaterState.CheckResultEffect.APPLIED_CLEAR_AVAILABLE,
            state.onCheckWithoutUpdate(started.generation)
        );
        assertEquals(UpdateState.UP_TO_DATE, state.state());
        assertNull(state.failure());
        assertFalse(state.dialogLifecycle().isRequested());

        // Switching channel mid-check invalidates the in-flight generation and bypasses cooldown.
        AppUpdaterState.CheckDecision next = state.beginCheck(false, true, now, 0);
        assertEquals(AppUpdaterState.CheckAction.START, next.action);
        assertEquals(
            AppUpdaterState.ChannelSwitchOutcome.SWITCHED_CANCELLED_CHECK,
            state.onChannelSwitched()
        );
        assertEquals(UpdateState.IDLE, state.state());
        // Stale answer from cancelled generation is ignored.
        assertFalse(state.onCheckAvailable(next.generation, manifest("2026.12.1", 1024), false));
        assertNull(state.available());
        assertEquals(UpdateState.IDLE, state.state());

        // Immediate silent check after channel switch runs despite recent lastCheck.
        AppUpdaterState.CheckDecision afterSwitch = state.beginCheck(false, true, now, recent);
        assertEquals(AppUpdaterState.CheckAction.START, afterSwitch.action);
        assertTrue(afterSwitch.generation > next.generation);
    }

    @Test
    public void silentCheckFailureKeepsExistingCandidateWhileManualFailureOpensErrorDialog() {
        AppUpdaterState state = new AppUpdaterState();
        UpdateManifest v1 = manifest("2026.12.1", 2048);

        AppUpdaterState.CheckDecision check1 = state.beginCheck(false, true, 1000L, 0);
        assertTrue(state.onCheckAvailable(check1.generation, v1, true));
        assertEquals(UpdateState.READY_TO_INSTALL, state.state());
        assertTrue(state.isCached());

        // Silent re-check fails: existing ready-to-install candidate stays intact.
        AppUpdaterState.CheckDecision check2 = state.beginCheck(false, true, 2000L, 0);
        assertEquals(AppUpdaterState.CheckResultEffect.APPLIED, state.onCheckFailure(check2.generation));
        assertEquals(UpdateState.READY_TO_INSTALL, state.state());
        assertEquals(v1, state.available());
        assertTrue(state.isCached());
        assertEquals(UpdateFailure.CHECK, state.failure());
        assertFalse(state.dialogLifecycle().isRequested());

        // Manual check fails: transitions to ERROR for the panel without a dialog.
        AppUpdaterState.CheckDecision check3 = state.beginCheck(true, true, 3000L, 2000L);
        assertEquals(AppUpdaterState.CheckResultEffect.APPLIED, state.onCheckFailure(check3.generation));
        assertEquals(UpdateState.ERROR, state.state());
        assertEquals(UpdateFailure.CHECK, state.failure());
        assertFalse(state.dialogLifecycle().isRequested());

        // Manual incompatible check withdraws candidate and shows INCOMPATIBLE error.
        AppUpdaterState.CheckDecision check4 = state.beginCheck(true, true, 4000L, 3000L);
        assertEquals(
            AppUpdaterState.CheckResultEffect.APPLIED_CLEAR_AVAILABLE,
            state.onCheckIncompatible(check4.generation)
        );
        assertEquals(UpdateState.ERROR, state.state());
        assertEquals(UpdateFailure.INCOMPATIBLE, state.failure());
        assertNull(state.available());
        assertFalse(state.dialogLifecycle().isRequested());
    }

    @Test
    public void downloadProgressCancellationAndVerifiedRenameRacePreserveCacheCorrectness() {
        AppUpdaterState state = new AppUpdaterState();
        UpdateManifest v1 = manifest("2026.12.2", 1000);
        AppUpdaterState.CheckDecision check = state.beginCheck(false, true, 1000L, 0);
        assertTrue(state.onCheckAvailable(check.generation, v1, false));
        assertEquals(AppUpdaterState.StartUpdateAction.BEGIN_DOWNLOAD, state.startUpdate(true));

        assertEquals(v1, state.beginDownload());
        assertEquals(UpdateState.DOWNLOADING, state.state());
        assertTrue(state.dialogLifecycle().isRequested());
        assertTrue(state.isBusy());
        assertEquals(0, state.progress());

        // Duplicate progress percent does not trigger redundant updates.
        assertTrue(state.updateDownloadProgress(500, 1000));
        assertEquals(50, state.progress());
        assertFalse(state.updateDownloadProgress(504, 1000));

        // Channel switch is refused while busy downloading.
        assertEquals(AppUpdaterState.ChannelSwitchOutcome.IGNORED, state.onChannelSwitched());

        // First cancel closes dialog and signals caller to disconnect; second cancel is idempotent.
        assertEquals(AppUpdaterState.CancelDownloadResult.CANCELLED_FIRST, state.cancelDownload());
        assertEquals(AppUpdaterState.CancelDownloadResult.CANCELLED_AGAIN, state.cancelDownload());
        assertFalse(state.dialogLifecycle().isRequested());

        // If verified rename already finished before cancel took effect, APK stays cached and stops at READY_TO_INSTALL.
        assertFalse(state.onDownloadVerifiedRename());
        assertEquals(UpdateState.READY_TO_INSTALL, state.state());
        assertTrue(state.isCached());
        assertEquals(100, state.progress());

        // A clean uncancelled download transitions to VERIFYING and asks caller to continue install.
        assertEquals(v1, state.beginDownload());
        assertTrue(state.onDownloadVerifiedRename());
        assertEquals(UpdateState.VERIFYING, state.state());
        assertTrue(state.isCached());

        // A download cancelled before rename returns to AVAILABLE without cache.
        assertEquals(v1, state.beginDownload());
        assertEquals(AppUpdaterState.CancelDownloadResult.CANCELLED_FIRST, state.cancelDownload());
        assertTrue(state.onDownloadCancelled());
        assertEquals(UpdateState.AVAILABLE, state.state());
        assertFalse(state.isCached());
        assertEquals(0, state.progress());

        // A failed transaction keeps the dialog requested for the error state.
        AppUpdaterState failedDownload = new AppUpdaterState();
        AppUpdaterState.CheckDecision found = failedDownload.beginCheck(false, true, 1000L, 0);
        assertTrue(failedDownload.onCheckAvailable(found.generation, v1, false));
        assertEquals(AppUpdaterState.StartUpdateAction.BEGIN_DOWNLOAD, failedDownload.startUpdate(true));
        assertEquals(v1, failedDownload.beginDownload());
        assertTrue(failedDownload.onDownloadFailed(UpdateFailure.DOWNLOAD));
        assertEquals(UpdateState.ERROR, failedDownload.state());
        assertEquals(UpdateFailure.DOWNLOAD, failedDownload.failure());
        assertTrue(failedDownload.dialogLifecycle().isRequested());
    }

    @Test
    public void installPermissionAndBlockedPromptRecoveryRespectExplicitUserClose() {
        AppUpdaterState state = new AppUpdaterState();
        UpdateManifest v1 = manifest("2026.12.3", 4096);
        AppUpdaterState.CheckDecision check = state.beginCheck(false, true, 1000L, 0);
        assertTrue(state.onCheckAvailable(check.generation, v1, true));

        // Without install permission, enter PERMISSION_REQUIRED and resume once granted.
        assertEquals(AppUpdaterState.ContinueInstallAction.REQUEST_PERMISSION, state.beginInstall(false));
        assertEquals(UpdateState.PERMISSION_REQUIRED, state.state());
        assertTrue(state.dialogLifecycle().isRequested());
        state.onOpenInstallSettingsSucceeded();
        assertEquals(AppUpdaterState.ResumeAction.NONE, state.onResume(false));
        assertEquals(AppUpdaterState.ResumeAction.CONTINUE_INSTALL, state.onResume(true));

        // Start install session with permission.
        assertEquals(AppUpdaterState.ContinueInstallAction.START_SESSION, state.beginInstall(true));
        assertEquals(UpdateState.INSTALLING, state.state());
        assertTrue(state.isSessionInFlight());
        state.setCurrentSessionId(11);
        state.clearSessionInFlight();

        // User explicitly closes our dialog during INSTALLING, then system prompt launches and app pauses.
        state.onUserCloseDialog();
        assertFalse(state.dialogLifecycle().isRequested());
        assertEquals(
            AppUpdaterState.PendingActionEffect.PROMPT_STARTED,
            state.onInstallPendingUserAction(11, true)
        );
        state.onPause();

        // Resuming without a terminal result recovers to READY_TO_INSTALL without reopening the closed dialog.
        assertEquals(AppUpdaterState.ResumeAction.RECOVERED_TO_READY, state.onResume(true));
        assertEquals(UpdateState.READY_TO_INSTALL, state.state());
        assertFalse(state.dialogLifecycle().isRequested());

        // Starting a fresh attempt resets explicit-close suppression, so recovery reopens the dialog.
        assertEquals(AppUpdaterState.ContinueInstallAction.START_SESSION, state.beginInstall(true));
        state.setCurrentSessionId(12);
        state.clearSessionInFlight();
        assertEquals(
            AppUpdaterState.PendingActionEffect.PROMPT_STARTED,
            state.onInstallPendingUserAction(12, true)
        );
        state.onPause();
        state.dialogLifecycle().close();
        // Dialog was not closed during INSTALLING via onUserCloseDialog, so recovery requests it.
        assertEquals(AppUpdaterState.ResumeAction.RECOVERED_TO_READY, state.onResume(true));
        assertTrue(state.dialogLifecycle().isRequested());
    }

    @Test
    public void terminalInstallResultsAndDeferredCleanupGuardLiveVersion() {
        AppUpdaterState state = new AppUpdaterState();
        UpdateManifest v1 = manifest("2026.12.3", 4096);
        AppUpdaterState.CheckDecision check = state.beginCheck(false, true, 1000L, 0);
        assertTrue(state.onCheckAvailable(check.generation, v1, true));

        assertEquals(AppUpdaterState.ContinueInstallAction.START_SESSION, state.beginInstall(true));
        state.setCurrentSessionId(21);
        state.clearSessionInFlight();

        // Stale session receipt is ignored.
        assertEquals(
            AppUpdaterState.TerminalResultEffect.IGNORED,
            state.onTerminalInstallResult(20, AppUpdaterState.InstallOutcome.SUCCESS)
        );
        assertEquals(UpdateState.INSTALLING, state.state());

        // Deferred cleanup for the live version is suppressed; an older version is returned.
        state.deferCleanup("2026.12.3");
        assertNull(state.consumeDeferredCleanupVersion());
        state.deferCleanup("2026.12.1");
        assertEquals("2026.12.1", state.consumeDeferredCleanupVersion());
        assertNull(state.consumeDeferredCleanupVersion());

        // Conflict clears candidate and points releasesUrl() to the releases list.
        assertEquals(
            AppUpdaterState.TerminalResultEffect.CONFLICT_CLEAR,
            state.onTerminalInstallResult(21, AppUpdaterState.InstallOutcome.CONFLICT)
        );
        assertEquals(UpdateState.ERROR, state.state());
        assertEquals(UpdateFailure.CONFLICT, state.failure());
        assertNull(state.available());
        assertFalse(state.isCached());
        assertEquals(UpdateManifest.releasesPageUrl(), state.releasesUrl());

        // Unsupported build fails fast and points to releases list.
        AppUpdaterState unsupported = new AppUpdaterState();
        assertEquals(
            AppUpdaterState.CheckAction.UNSUPPORTED,
            unsupported.beginCheck(true, false, 1000L, 0).action
        );
        assertEquals(UpdateState.ERROR, unsupported.state());
        assertEquals(UpdateFailure.UNSUPPORTED, unsupported.failure());
        assertEquals(UpdateManifest.releasesPageUrl(), unsupported.releasesUrl());
        assertFalse(unsupported.dialogLifecycle().isRequested());

        // A Nightly build routes manual downloads and failures to the install docs.
        unsupported.setNightlyTrack(true);
        assertEquals(UpdateManifest.nightlyInstallUrl(), unsupported.releasesUrl());
        AppUpdaterState nightly = new AppUpdaterState();
        nightly.setNightlyTrack(true);
        UpdateManifest next = UpdateManifest.parseNightly(
            "{\"version\":\"0.0.83-ci.g4d2e1ab\","
                + "\"versionCode\":83,"
                + "\"minSdk\":24,"
                + "\"apk\":\"Neha-0.0.83-ci.g4d2e1ab-release.apk\","
                + "\"size\":1024,"
                + "\"sha256\":\"" + SHA + "\"}"
        );
        AppUpdaterState.CheckDecision nightlyCheck = nightly.beginCheck(true, true, 1000L, 0);
        assertTrue(nightly.onCheckAvailable(nightlyCheck.generation, next, false));
        assertEquals(UpdateManifest.nightlyInstallUrl(), nightly.releasesUrl());

        // Destroy blocks subsequent operations.
        state.destroy();
        assertTrue(state.isDestroyed());
        assertEquals(AppUpdaterState.CheckAction.DESTROYED, state.beginCheck(true, true, 5000L, 0).action);
        assertEquals(AppUpdaterState.StartUpdateAction.IGNORED, state.startUpdate(true));
    }
}
