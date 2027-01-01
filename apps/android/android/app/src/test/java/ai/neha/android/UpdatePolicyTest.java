package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.io.File;
import java.nio.file.Files;
import org.junit.Test;

public class UpdatePolicyTest {

    @Test
    public void cooldownSuppressesOnlySilentChecksAndHandlesClockChanges() {
        long now = 9_000_000_000L;
        long last = now - UpdatePolicy.CHECK_COOLDOWN_MS;
        assertTrue(UpdatePolicy.shouldCheckSilently(now, 0));
        assertFalse(UpdatePolicy.shouldCheckSilently(now, last + 1));
        assertTrue(UpdatePolicy.shouldCheckSilently(now, last));
        assertTrue(UpdatePolicy.shouldCheckSilently(now, now + 1));
        assertEquals(1, UpdatePolicy.silentCheckDelayMs(now, last + 1));
        assertEquals(0, UpdatePolicy.silentCheckDelayMs(now, last));
    }

    @Test
    public void changingTheBetaPreferenceChecksImmediatelyInsideTheCooldown() {
        long now = 9_000_000_000L;
        long recent = now - 60_000L;
        assertFalse(UpdatePolicy.shouldCheckSilently(now, recent));
        // Turning the Beta switch on (or off) changes the feed, so the next
        // silent check runs even though the previous channel checked recently.
        assertTrue(UpdatePolicy.shouldRunSilentCheck(false, true, now, recent));
        assertFalse(UpdatePolicy.shouldRunSilentCheck(false, false, now, recent));
        assertTrue(UpdatePolicy.shouldRunSilentCheck(true, false, now, recent));
        assertTrue(UpdatePolicy.shouldRunSilentCheck(false, false, now, 0));
    }

    @Test
    public void firstLaunchRootAndBundledPagesAreAccepted() {
        assertTrue(UpdatePolicy.isBundledPagePath("/"));
        assertTrue(UpdatePolicy.isBundledPagePath("/index.html"));
        assertTrue(UpdatePolicy.isBundledPagePath("/error.html"));
        assertTrue(UpdatePolicy.isBundledPagePath(""));
        assertFalse(UpdatePolicy.isBundledPagePath("/space"));
        assertFalse(UpdatePolicy.isBundledPagePath("/index.html/other"));
    }

    @Test
    public void aManualCallerUpgradesAnInFlightAutomaticCheck() {
        assertFalse(UpdatePolicy.mergeManualCaller(false, false));
        assertTrue(UpdatePolicy.mergeManualCaller(false, true));
        assertTrue(UpdatePolicy.mergeManualCaller(true, false));
    }

    @Test
    public void onlyASuccessfulCheckWithoutAnUpdateWithdrawsTheOldCandidate() {
        assertTrue(UpdatePolicy.shouldWithdrawAvailable(true, false));
        assertFalse(UpdatePolicy.shouldWithdrawAvailable(true, true));
        assertFalse(UpdatePolicy.shouldWithdrawAvailable(false, false));
        assertFalse(UpdatePolicy.shouldWithdrawAvailable(false, true));
    }

    @Test
    public void bannerKeepsTheVersionAndDownloadSizeFirstForNarrowScreens() {
        assertEquals("Neha v2026.12.1 · 8.4 MB", UpdatePolicy.bannerText("2026.12.1", 8812544));
        assertEquals("Neha #83 · 8.4 MB", UpdatePolicy.bannerText("0.0.83-ci.g4d2e1ab", 8812544));
        assertEquals("✓ Neha v2026.12.1", UpdatePolicy.bannerReadyText("2026.12.1"));
        assertEquals("✓ Neha #83", UpdatePolicy.bannerReadyText("0.0.83-ci.g4d2e1ab"));
        assertEquals("Neha v2026.12.1", UpdatePolicy.appTarget("2026.12.1"));
        assertEquals("Neha #83", UpdatePolicy.appTarget("0.0.83-ci.g4d2e1ab"));
        assertTrue(UpdatePolicy.isNightlyTrack("0.0.83-ci.g4d2e1ab"));
        assertFalse(UpdatePolicy.isNightlyTrack("2026.12.1"));
        assertFalse(UpdatePolicy.isNightlyTrack("0.0.0-dev"));
    }

    @Test
    public void theBannerNeedsASupportedBuildAVisibleSpaceAndANewUndismissedUpdate() {
        assertTrue(UpdatePolicy.shouldShowBanner(true, true, true, false));
        assertFalse(UpdatePolicy.shouldShowBanner(false, true, true, false));
        assertFalse(UpdatePolicy.shouldShowBanner(true, false, true, false));
        assertFalse(UpdatePolicy.shouldShowBanner(true, true, false, false));
        assertFalse(UpdatePolicy.shouldShowBanner(true, true, true, true));
    }

    @Test
    public void aSavedManifestIsRestoredOnlyForASupportedBuild() {
        assertTrue(UpdatePolicy.shouldRestoreAvailable(true, true));
        assertFalse(UpdatePolicy.shouldRestoreAvailable(false, true));
        assertFalse(UpdatePolicy.shouldRestoreAvailable(true, false));
        assertFalse(UpdatePolicy.shouldRestoreAvailable(false, false));
    }

    @Test
    public void installResultsAreAcceptedByTheirStatusExtraWithoutAnAction() {
        assertTrue(UpdatePolicy.acceptsInstallResult(null, true));
        assertTrue(UpdatePolicy.acceptsInstallResult("unexpected.action", true));
        assertFalse(UpdatePolicy.acceptsInstallResult(null, false));
        assertFalse(UpdatePolicy.acceptsInstallResult("android.content.pm.extra.STATUS", false));
    }

    @Test
    public void permissionResumeContinuesOnlyTheFlowThatOpenedSettings() {
        assertFalse(UpdatePolicy.shouldContinueAfterResume(false, true));
        assertFalse(UpdatePolicy.shouldContinueAfterResume(true, false));
        assertTrue(UpdatePolicy.shouldContinueAfterResume(true, true));
    }

    @Test
    public void resumeDuringTheSessionWriteDoesNotRecoverTheInstall() {
        assertFalse(UpdatePolicy.shouldRecoverInstallAfterResume(false, true, true, UpdateState.INSTALLING, true));
        // Defensive: even a stale awaiting flag cannot bypass the in-flight write.
        assertFalse(UpdatePolicy.shouldRecoverInstallAfterResume(true, true, true, UpdateState.INSTALLING, true));
    }

    @Test
    public void resumeAfterLeavingTheSystemPromptReturnsToInstall() {
        assertTrue(UpdatePolicy.shouldRecoverInstallAfterResume(true, true, false, UpdateState.INSTALLING, true));
    }

    @Test
    public void resumeWithoutLeavingTheSystemPromptDoesNotRecover() {
        assertFalse(UpdatePolicy.shouldRecoverInstallAfterResume(true, false, false, UpdateState.INSTALLING, true));
    }

    @Test
    public void terminalInstallResultsDoNotRecoverTheInstall() {
        // SUCCESS leaves IDLE, ABORTED leaves READY_TO_INSTALL, CONFLICT leaves ERROR;
        // each clears awaitingSystemConfirm before the next resume.
        assertFalse(UpdatePolicy.shouldRecoverInstallAfterResume(false, true, false, UpdateState.IDLE, true));
        assertFalse(UpdatePolicy.shouldRecoverInstallAfterResume(false, true, false, UpdateState.READY_TO_INSTALL, true));
        assertFalse(UpdatePolicy.shouldRecoverInstallAfterResume(false, true, false, UpdateState.ERROR, true));
        assertFalse(UpdatePolicy.shouldRecoverInstallAfterResume(true, true, false, UpdateState.READY_TO_INSTALL, true));
        assertFalse(UpdatePolicy.shouldRecoverInstallAfterResume(true, true, false, UpdateState.INSTALLING, false));
    }

    @Test
    public void installReceiptsApplyOnlyToTheCurrentSession() {
        assertTrue(UpdatePolicy.isCurrentInstallResult(7, 7));
        assertFalse(UpdatePolicy.isCurrentInstallResult(7, 8));
        assertFalse(UpdatePolicy.isCurrentInstallResult(-1, -1));
        assertFalse(UpdatePolicy.isCurrentInstallResult(0, -1));
    }

    @Test
    public void aNewInstanceHandlesReceiptsForTheCommittedSessionOnly() {
        // The live attempt has not started, but the committed session still owns its
        // PENDING/CONFLICT results.
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.COMMITTED,
            UpdatePolicy.routeInstallReceipt(7, -1, false, 7)
        );
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.CURRENT,
            UpdatePolicy.routeInstallReceipt(7, 7, false, 7)
        );
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.IGNORED,
            UpdatePolicy.routeInstallReceipt(6, -1, false, 7)
        );
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.IGNORED,
            UpdatePolicy.routeInstallReceipt(6, 8, false, 7)
        );
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.IGNORED,
            UpdatePolicy.routeInstallReceipt(-1, -1, false, 7)
        );
        // A newer attempt is live: the old committed session is stale, not current.
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.STALE_COMMITTED,
            UpdatePolicy.routeInstallReceipt(7, 8, false, 7)
        );
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.IGNORED,
            UpdatePolicy.routeInstallReceipt(6, 7, false, 8)
        );
    }

    @Test
    public void aCommittedReceiptStartsThePromptKeepsTheApkOrEndsTheSession() {
        assertEquals(
            UpdatePolicy.CommittedReceiptAction.START_CONFIRMATION,
            UpdatePolicy.committedReceiptAction(true, false)
        );
        assertEquals(
            UpdatePolicy.CommittedReceiptAction.KEEP_VERIFIED_APK,
            UpdatePolicy.committedReceiptAction(false, true)
        );
        // CONFLICT and every other terminal failure end the committed session.
        assertEquals(
            UpdatePolicy.CommittedReceiptAction.END_SESSION,
            UpdatePolicy.committedReceiptAction(false, false)
        );
    }

    @Test
    public void aCommittedAbortReturnsToInstallFromTheKeptApk() {
        assertEquals(UpdateState.READY_TO_INSTALL, UpdatePolicy.afterCommittedAbort(7, -1, false, true));
        assertEquals(UpdateState.AVAILABLE, UpdatePolicy.afterCommittedAbort(7, -1, false, false));
        assertEquals(UpdateState.READY_TO_INSTALL, UpdatePolicy.afterCommittedAbort(7, 7, false, true));
    }

    @Test
    public void anOlderCommittedReceiptCannotChangeANewerLiveAttempt() {
        // live=B is writing, the receipt belongs to the old committed A.
        assertFalse(UpdatePolicy.committedReceiptOwnsLive(7, 8, false));
        assertFalse(UpdatePolicy.committedReceiptOwnsLive(7, 8, true));
        assertFalse(UpdatePolicy.committedReceiptOwnsLive(7, 7, true));
        assertTrue(UpdatePolicy.committedReceiptOwnsLive(7, -1, false));
        assertTrue(UpdatePolicy.committedReceiptOwnsLive(7, 7, false));

        // Neither an ABORTED nor a CONFLICT route may rewrite B's state.
        assertNull(UpdatePolicy.afterCommittedAbort(7, 8, false, true));
        assertNull(UpdatePolicy.afterCommittedAbort(7, 8, true, true));
    }

    @Test
    public void anOldAttemptIdCannotRouteAsCurrentAfterARestart() {
        // A=1 committed, B=2 finished and cleared the pending record, the process
        // restarted, and a new attempt got 3: A's late receipt is not CURRENT.
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.IGNORED,
            UpdatePolicy.routeInstallReceipt(1, 3, false, -1)
        );
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.IGNORED,
            UpdatePolicy.routeInstallReceipt(1, 3, false, 3)
        );
    }

    @Test
    public void anAttemptBeingAllocatedMakesAnOlderCommittedPromptStale() {
        // The retry has set sessionInFlight but its attempt id is still being
        // allocated; the old committed prompt must not open beside it.
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.STALE_COMMITTED,
            UpdatePolicy.routeInstallReceipt(7, -1, true, 7)
        );
        // A session older than the committed one is still ignored.
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.IGNORED,
            UpdatePolicy.routeInstallReceipt(6, -1, true, 7)
        );
    }

    @Test
    public void aRecreatedActivityWithoutAnAttemptLeavesTheCommittedPrompt() {
        // No new install is being written, so A still owns its system prompt.
        assertEquals(
            UpdatePolicy.InstallReceiptRoute.COMMITTED,
            UpdatePolicy.routeInstallReceipt(7, -1, false, 7)
        );
    }

    @Test
    public void oldCommittedCacheCleanupWaitsForTheNewerAttemptToEnd() {
        // A different live session, an in-flight write, or a busy live instance all
        // protect the new attempt's `.part` and rename target.
        assertTrue(UpdatePolicy.shouldDeferCommittedCacheCleanup(7, 8, false, false));
        assertTrue(UpdatePolicy.shouldDeferCommittedCacheCleanup(7, 8, true, false));
        assertTrue(UpdatePolicy.shouldDeferCommittedCacheCleanup(7, -1, false, true));
        assertFalse(UpdatePolicy.shouldDeferCommittedCacheCleanup(7, -1, false, false));
        assertFalse(UpdatePolicy.shouldDeferCommittedCacheCleanup(7, 7, false, false));
    }

    @Test
    public void anExplicitCloseSurvivesTheSystemPromptButNotANewAttempt() {
        assertTrue(UpdatePolicy.installDialogDismissed(false, UpdatePolicy.InstallDialogEvent.USER_CLOSE));
        // A PENDING receipt starts the system prompt but must not reopen our dialog.
        assertTrue(UpdatePolicy.installDialogDismissed(true, UpdatePolicy.InstallDialogEvent.SYSTEM_PROMPT));
        assertFalse(UpdatePolicy.installDialogDismissed(true, UpdatePolicy.InstallDialogEvent.NEW_ATTEMPT));
        assertFalse(UpdatePolicy.installDialogDismissed(true, UpdatePolicy.InstallDialogEvent.TERMINAL_RESULT));
    }

    @Test
    public void aDownloadOutcomeKeepsItsCacheAndInstallRoute() {
        UpdatePolicy.DownloadOutcome cancelledBeforeRename = UpdatePolicy.afterDownload(true, false);
        assertEquals(UpdateState.AVAILABLE, cancelledBeforeRename.state);
        assertFalse(cancelledBeforeRename.cached);

        UpdatePolicy.DownloadOutcome cancelledAfterRename = UpdatePolicy.afterDownload(true, true);
        assertEquals(UpdateState.READY_TO_INSTALL, cancelledAfterRename.state);
        assertTrue(cancelledAfterRename.cached);

        UpdatePolicy.DownloadOutcome completed = UpdatePolicy.afterDownload(false, true);
        assertEquals(UpdateState.VERIFYING, completed.state);
        assertTrue(completed.cached);
    }

    @Test
    public void aReceiptOwnsOnlyItsOwnCacheVersionAndManifest() throws Exception {
        File directory = Files.createTempDirectory("neha-receipt-cache").toFile();
        try {
            File receiptApk = new File(directory, "Neha-2026.12.1-release.apk");
            File receiptPart = new File(directory, "Neha-2026.12.1-release.apk.part");
            File otherApk = new File(directory, "Neha-2026.12.2-release.apk");
            File otherPart = new File(directory, "Neha-2026.12.2-release.apk.part");
            for (File file : new File[] { receiptApk, receiptPart, otherApk, otherPart }) {
                assertTrue(file.createNewFile());
            }

            UpdatePolicy.pruneReceipt(directory, "2026.12.1");
            assertFalse(receiptApk.exists());
            assertFalse(receiptPart.exists());
            // Another downloaded version and its partial file must survive.
            assertTrue(otherApk.exists());
            assertTrue(otherPart.exists());

            assertTrue(UpdatePolicy.manifestBelongsToReceipt("2026.12.1", "2026.12.1"));
            assertFalse(UpdatePolicy.manifestBelongsToReceipt("2026.12.2", "2026.12.1"));
            assertFalse(UpdatePolicy.manifestBelongsToReceipt(null, "2026.12.1"));
        } finally {
            File[] files = directory.listFiles();
            if (files != null) for (File file : files) file.delete();
            directory.delete();
        }
    }

    @Test
    public void automaticChecksWaitForBusyWorkAndOtherwiseUseTheCooldown() {
        long now = 9_000_000_000L;
        long last = now - UpdatePolicy.CHECK_COOLDOWN_MS;
        assertEquals(UpdatePolicy.BUSY_CHECK_RETRY_MS, UpdatePolicy.nextAutomaticCheckDelayMs(true, now, last));
        assertEquals(UpdatePolicy.CHECK_COOLDOWN_MS, UpdatePolicy.nextAutomaticCheckDelayMs(false, now, now));
        assertEquals(UpdatePolicy.FIRST_CHECK_DELAY_MS, UpdatePolicy.nextAutomaticCheckDelayMs(false, now, last));
        assertEquals(UpdatePolicy.FIRST_CHECK_DELAY_MS, UpdatePolicy.nextAutomaticCheckDelayMs(false, now, now + 1));
    }

    @Test
    public void dismissalIsScopedToTheExactVersionCode() {
        assertFalse(UpdatePolicy.isDismissed(261200299, 261200199));
        assertTrue(UpdatePolicy.isDismissed(261200199, 261200199));
        assertFalse(UpdatePolicy.isDismissed(261200199, 0));
    }

    @Test
    public void cacheNamesAndColdStartCleanupFollowTheVersionCode() {
        assertEquals("Neha-2026.12.1-release.apk", UpdatePolicy.apkName("2026.12.1"));
        assertEquals("Neha-2026.12.1-release.apk.part", UpdatePolicy.partName("2026.12.1"));
        assertTrue(UpdatePolicy.shouldClean("anything.part", 261200199));
        assertTrue(UpdatePolicy.shouldClean("Neha-2026.11.999-release.apk", 261200199));
        assertTrue(UpdatePolicy.shouldClean("Neha-2026.12.1-release.apk", 261200199));
        assertFalse(UpdatePolicy.shouldClean("Neha-2026.12.2-release.apk", 261200199));
        assertTrue(UpdatePolicy.shouldClean("Neha-0.0.411-ci.gfe3c569-release.apk", 412));
        assertTrue(UpdatePolicy.shouldClean("Neha-0.0.412-ci.gfe3c569-release.apk", 412));
        assertFalse(UpdatePolicy.shouldClean("Neha-0.0.413-ci.gfe3c569-release.apk", 412));
        assertFalse(UpdatePolicy.shouldClean("unrelated.txt", 1));
        // Old pre-CalVer names are not interpreted as versions; prune removes them.
        assertFalse(UpdatePolicy.shouldClean("Neha-0.1.0-release.apk", 261200199));
    }

    @Test
    public void cleanupAndPruneRemoveOnlySupersededUpdateFiles() throws Exception {
        File directory = Files.createTempDirectory("neha-update-policy").toFile();
        try {
            File old = new File(directory, "Neha-2026.11.1-release.apk");
            File current = new File(directory, "Neha-2026.12.1-release.apk");
            File newer = new File(directory, "Neha-2026.12.2-release.apk");
            File part = new File(directory, "Neha-2026.12.3-release.apk.part");
            File unrelated = new File(directory, "keep.txt");
            for (File file : new File[] { old, current, newer, part, unrelated }) assertTrue(file.createNewFile());

            UpdatePolicy.clean(directory, 261200199);
            assertFalse(old.exists());
            assertFalse(current.exists());
            assertFalse(part.exists());
            assertTrue(newer.exists());
            assertTrue(unrelated.exists());

            assertTrue(current.createNewFile());
            UpdatePolicy.prune(directory, current.getName());
            assertTrue(current.exists());
            assertFalse(newer.exists());
            assertTrue(unrelated.exists());
        } finally {
            File[] files = directory.listFiles();
            if (files != null) for (File file : files) file.delete();
            directory.delete();
        }
    }

    @Test
    public void betaPreferenceDefaultsFollowTheBuildAndTheStoredChoiceWins() {
        assertTrue(UpdatePolicy.receiveBeta(null, true));
        assertFalse(UpdatePolicy.receiveBeta(null, false));
        assertTrue(UpdatePolicy.receiveBeta(Boolean.TRUE, false));
        assertFalse(UpdatePolicy.receiveBeta(Boolean.FALSE, true));
    }

    @Test
    public void releaseAndConfiguredNightlyBuildsCheckForUpdates() {
        assertTrue(UpdatePolicy.supportsAutomaticUpdates(false, "stable", ""));
        assertTrue(UpdatePolicy.supportsAutomaticUpdates(false, "beta", ""));
        assertTrue(
            UpdatePolicy.supportsAutomaticUpdates(false, "nightly", "https://dl.neha.bot/nightly")
        );
        assertFalse(UpdatePolicy.supportsAutomaticUpdates(false, "nightly", ""));
        assertFalse(UpdatePolicy.supportsAutomaticUpdates(false, "nightly", "   "));
        assertFalse(UpdatePolicy.supportsAutomaticUpdates(false, "nightly", null));
        assertFalse(UpdatePolicy.supportsAutomaticUpdates(false, "debug", "https://dl.neha.bot/nightly"));
        assertFalse(UpdatePolicy.supportsAutomaticUpdates(true, "stable", ""));
        assertFalse(UpdatePolicy.supportsAutomaticUpdates(true, "beta", ""));
        assertFalse(
            UpdatePolicy.supportsAutomaticUpdates(true, "nightly", "https://dl.neha.bot/nightly")
        );
    }

    @Test
    public void theCacheDirectoryIsRecreatedWhenAndroidReclaimedIt() throws Exception {
        File parent = Files.createTempDirectory("neha-update-dir").toFile();
        try {
            File nested = new File(parent, "updates");
            assertFalse(nested.exists());
            assertTrue(UpdatePolicy.ensureDirectory(nested));
            assertTrue(nested.isDirectory());
            assertTrue(UpdatePolicy.ensureDirectory(nested));

            File file = new File(parent, "not-a-directory");
            assertTrue(file.createNewFile());
            assertFalse(UpdatePolicy.ensureDirectory(file));
        } finally {
            File nested = new File(parent, "updates");
            if (nested.isDirectory()) {
                File[] files = nested.listFiles();
                if (files != null) for (File file : files) file.delete();
                nested.delete();
            }
            new File(parent, "not-a-directory").delete();
            parent.delete();
        }
    }
}
