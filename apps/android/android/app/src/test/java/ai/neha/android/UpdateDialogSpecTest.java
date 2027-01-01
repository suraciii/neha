package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class UpdateDialogSpecTest {

    private static UpdateDialogSpec spec(UpdateState state, UpdateFailure failure) {
        return UpdateDialogSpec.forUpdate(state, failure, "2026.12.1", 8812544, 42, false, true, false);
    }

    @Test
    public void everyVisibleStateCarriesATitleAndTheRightDefaultActions() {
        UpdateDialogSpec checking = spec(UpdateState.CHECKING, null);
        assertTrue(checking.visible);
        assertEquals("Neha", checking.title);
        assertEquals(UpdateDialogSpec.Action.CLOSE, checking.negativeAction);
        assertTrue(checking.indeterminate);

        UpdateDialogSpec ready = spec(UpdateState.READY_TO_INSTALL, null);
        assertEquals(UpdateDialogSpec.Action.INSTALL, ready.positiveAction);
        assertEquals(UpdateDialogSpec.Action.CLOSE, ready.negativeAction);
        assertEquals("Neha v2026.12.1 is downloaded", ready.message);

        UpdateDialogSpec available = spec(UpdateState.AVAILABLE, null);
        assertEquals(UpdateDialogSpec.Action.START_DOWNLOAD, available.positiveAction);
        assertEquals("Update", available.positive);
        assertEquals("Neha v2026.12.1 is available (8.4 MB)", available.message);
    }

    @Test
    public void installingStaysClosableAndKeepsTheVerifiedApkForARetry() {
        UpdateDialogSpec installing = spec(UpdateState.INSTALLING, null);

        assertTrue(installing.visible);
        assertTrue(installing.cancelable);
        assertEquals(UpdateDialogSpec.Action.NONE, installing.positiveAction);
        assertEquals("Close", installing.negative);
        assertEquals(UpdateDialogSpec.Action.CLOSE, installing.negativeAction);
        assertEquals("Neha", installing.title);
        assertTrue(installing.indeterminate);
        assertTrue(installing.message.contains("2026.12.1"));
        assertFalse(installing.horizontal);
    }

    @Test
    public void aCancellingDownloadShowsProgressAndCannotBeClosedTwice() {
        UpdateDialogSpec downloading = UpdateDialogSpec.forUpdate(
            UpdateState.DOWNLOADING,
            null,
            "2026.12.1",
            8812544,
            42,
            false,
            true,
            false
        );
        assertTrue(downloading.horizontal);
        assertTrue(downloading.cancelable);
        assertEquals(UpdateDialogSpec.Action.CANCEL_DOWNLOAD, downloading.negativeAction);
        assertEquals("Downloading v2026.12.1 (42%)", downloading.message);

        UpdateDialogSpec cancelling = UpdateDialogSpec.forUpdate(
            UpdateState.DOWNLOADING,
            null,
            "2026.12.1",
            8812544,
            42,
            true,
            true,
            false
        );
        assertFalse(cancelling.cancelable);
        assertEquals("Cancelling…", cancelling.message);
    }

    @Test
    public void verifyingIsIndeterminateAndNotCancelable() {
        UpdateDialogSpec verifying = spec(UpdateState.VERIFYING, null);
        assertTrue(verifying.indeterminate);
        assertFalse(verifying.cancelable);
        assertEquals(UpdateDialogSpec.Action.NONE, verifying.positiveAction);
        assertEquals(UpdateDialogSpec.Action.NONE, verifying.negativeAction);
    }

    @Test
    public void permissionRequiredOffersSettingsAndCancel() {
        UpdateDialogSpec permission = spec(UpdateState.PERMISSION_REQUIRED, null);
        assertEquals(UpdateDialogSpec.Action.OPEN_SETTINGS, permission.positiveAction);
        assertEquals(UpdateDialogSpec.Action.CANCEL_PERMISSION, permission.negativeAction);
    }

    @Test
    public void failuresOfferTheRetryThatCanActuallyHelp() {
        UpdateDialogSpec check = spec(UpdateState.ERROR, UpdateFailure.CHECK);
        assertEquals("Update", check.title);
        assertEquals(UpdateDialogSpec.Action.RETRY_CHECK, check.positiveAction);
        assertEquals(UpdateDialogSpec.Action.CLOSE, check.negativeAction);

        UpdateDialogSpec verify = spec(UpdateState.ERROR, UpdateFailure.VERIFY);
        assertEquals(UpdateDialogSpec.Action.START_DOWNLOAD, verify.positiveAction);
        assertTrue(verify.message.contains("verification failed"));

        UpdateDialogSpec storage = spec(UpdateState.ERROR, UpdateFailure.STORAGE);
        assertEquals(UpdateDialogSpec.Action.INSTALL, storage.positiveAction);
        assertEquals(UpdateDialogSpec.Action.VIEW_RELEASES, storage.neutralAction);

        // An install that could not record its session is retryable.
        UpdateDialogSpec install = spec(UpdateState.ERROR, UpdateFailure.INSTALL);
        assertEquals(UpdateDialogSpec.Action.INSTALL, install.positiveAction);
        assertEquals(UpdateDialogSpec.Action.VIEW_RELEASES, install.neutralAction);

        UpdateDialogSpec conflict = spec(UpdateState.ERROR, UpdateFailure.CONFLICT);
        assertEquals(UpdateDialogSpec.Action.VIEW_RELEASES, conflict.positiveAction);
        assertTrue(conflict.message.contains("different signature"));

        UpdateDialogSpec unsupported = spec(UpdateState.ERROR, UpdateFailure.UNSUPPORTED);
        assertEquals(UpdateDialogSpec.Action.VIEW_RELEASES, unsupported.positiveAction);
        assertTrue(unsupported.message.contains("Nightly"));
        UpdateDialogSpec unsupportedZh = UpdateDialogSpec.forUpdate(
            UpdateState.ERROR,
            UpdateFailure.UNSUPPORTED,
            null,
            0,
            0,
            false,
            true,
            true
        );
        assertTrue(unsupportedZh.message.contains("每日构建"));
    }

    @Test
    public void idleOrUnrequestedUpdatesShowNoDialog() {
        assertFalse(UpdateDialogSpec.forUpdate(UpdateState.AVAILABLE, null, "2026.12.1", 1, 0, false, false, false).visible);
        assertFalse(UpdateDialogSpec.forUpdate(UpdateState.IDLE, null, "2026.12.1", 1, 0, false, true, false).visible);
    }

    @Test
    public void chineseCopyUsesTheSameActionsWithTranslatedText() {
        UpdateDialogSpec installing = UpdateDialogSpec.forUpdate(
            UpdateState.INSTALLING,
            null,
            "2026.12.1",
            8812544,
            0,
            false,
            true,
            true
        );
        assertEquals("关闭", installing.negative);
        assertTrue(installing.message.contains("2026.12.1"));

        UpdateDialogSpec error = UpdateDialogSpec.forUpdate(
            UpdateState.ERROR,
            UpdateFailure.CHECK,
            "2026.12.1",
            0,
            0,
            false,
            true,
            true
        );
        assertEquals("重试", error.positive);
        assertEquals("关闭", error.negative);
        assertEquals("更新", error.title);
    }
}
