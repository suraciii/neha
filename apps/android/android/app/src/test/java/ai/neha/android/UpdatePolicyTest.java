package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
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
    public void bannerNamesTheVersionAndDownloadSizeInBothLanguages() {
        assertEquals("Neha v0.2.1 available (8.4 MB)", UpdatePolicy.bannerText("0.2.1", 8812544, false));
        assertEquals("Neha v0.2.1 可用（8.4 MB）", UpdatePolicy.bannerText("0.2.1", 8812544, true));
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
        assertFalse(UpdatePolicy.isDismissed(20002, 20001));
        assertTrue(UpdatePolicy.isDismissed(20001, 20001));
        assertFalse(UpdatePolicy.isDismissed(20001, 0));
    }

    @Test
    public void cacheNamesAndColdStartCleanupFollowTheVersionCode() {
        assertEquals("Neha-0.2.1-release.apk", UpdatePolicy.apkName("0.2.1"));
        assertEquals("Neha-0.2.1-release.apk.part", UpdatePolicy.partName("0.2.1"));
        assertTrue(UpdatePolicy.shouldClean("anything.part", 20001));
        assertTrue(UpdatePolicy.shouldClean("Neha-0.2.0-release.apk", 20001));
        assertTrue(UpdatePolicy.shouldClean("Neha-0.2.1-release.apk", 20001));
        assertTrue(UpdatePolicy.shouldClean("Neha-0.0.0-release.apk", 20001));
        assertFalse(UpdatePolicy.shouldClean("Neha-0.2.2-release.apk", 20001));
        assertFalse(UpdatePolicy.shouldClean("unrelated.txt", 1));
    }

    @Test
    public void cleanupAndPruneRemoveOnlySupersededUpdateFiles() throws Exception {
        File directory = Files.createTempDirectory("neha-update-policy").toFile();
        try {
            File old = new File(directory, "Neha-0.2.0-release.apk");
            File current = new File(directory, "Neha-0.2.1-release.apk");
            File newer = new File(directory, "Neha-0.2.2-release.apk");
            File part = new File(directory, "Neha-0.2.3-release.apk.part");
            File unrelated = new File(directory, "keep.txt");
            for (File file : new File[] { old, current, newer, part, unrelated }) assertTrue(file.createNewFile());

            UpdatePolicy.clean(directory, 20001);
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
}
