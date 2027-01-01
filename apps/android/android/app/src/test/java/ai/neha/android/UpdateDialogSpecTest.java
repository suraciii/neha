package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class UpdateDialogSpecTest {

    private static UpdateDialogSpec spec(UpdateState state, UpdateFailure failure) {
        return UpdateDialogSpec.forUpdate(state, failure, "2026.12.1", 8812544, 42, false, true, false);
    }

    private static UpdateDialogSpec spec(
        UpdateState state,
        UpdateFailure failure,
        String version,
        boolean chinese
    ) {
        return UpdateDialogSpec.forUpdate(state, failure, version, 8812544, 42, false, true, chinese);
    }

    @Test
    public void onlyTransactionStatesShowTheNativeDialog() {
        assertFalse(spec(UpdateState.CHECKING, null).visible);
        assertFalse(spec(UpdateState.UP_TO_DATE, null).visible);
        assertFalse(spec(UpdateState.AVAILABLE, null).visible);
        assertFalse(spec(UpdateState.READY_TO_INSTALL, null).visible);
        assertFalse(spec(UpdateState.IDLE, null).visible);
        assertFalse(spec(UpdateState.ERROR, UpdateFailure.CHECK).visible);
        assertFalse(spec(UpdateState.ERROR, UpdateFailure.INCOMPATIBLE).visible);
        assertFalse(spec(UpdateState.ERROR, UpdateFailure.UNSUPPORTED).visible);
        assertFalse(
            UpdateDialogSpec.forUpdate(
                UpdateState.DOWNLOADING,
                null,
                "2026.12.1",
                8812544,
                42,
                false,
                false,
                false
            ).visible
        );

        assertTrue(spec(UpdateState.DOWNLOADING, null).visible);
        assertTrue(spec(UpdateState.VERIFYING, null).visible);
        assertTrue(spec(UpdateState.PERMISSION_REQUIRED, null).visible);
        assertTrue(spec(UpdateState.INSTALLING, null).visible);
        for (UpdateFailure failure : new UpdateFailure[] {
            UpdateFailure.DOWNLOAD,
            UpdateFailure.VERIFY,
            UpdateFailure.STORAGE,
            UpdateFailure.CONFLICT,
            UpdateFailure.PERMISSION,
            UpdateFailure.INSTALL
        }) {
            assertTrue(failure.name(), spec(UpdateState.ERROR, failure).visible);
        }
    }

    @Test
    public void downloadingUsesTheShortTargetAndPercentInTheTitle() {
        UpdateDialogSpec stable = spec(UpdateState.DOWNLOADING, null, "2026.12.4", false);
        assertEquals("↓ Neha v2026.12.4   42%", stable.title);
        assertTrue(stable.titleAccessibility.contains("Downloading"));
        assertEquals("", stable.message);
        assertTrue(stable.horizontal);
        assertTrue(stable.cancelable);
        assertEquals("Cancel", stable.negative);
        assertEquals(UpdateDialogSpec.Action.CANCEL_DOWNLOAD, stable.negativeAction);

        UpdateDialogSpec nightly = spec(UpdateState.DOWNLOADING, null, "0.0.83-ci.g4d2e1ab", false);
        assertEquals("↓ Neha #83   42%", nightly.title);
        assertTrue(nightly.titleAccessibility.contains("Neha #83"));

        UpdateDialogSpec nightlyZh = spec(UpdateState.DOWNLOADING, null, "0.0.83-ci.g4d2e1ab", true);
        assertEquals("↓ Neha #83   42%", nightlyZh.title);
        assertTrue(nightlyZh.titleAccessibility.contains("正在下载"));

        UpdateDialogSpec cancelling = UpdateDialogSpec.forUpdate(
            UpdateState.DOWNLOADING,
            null,
            "0.0.83-ci.g4d2e1ab",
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
        assertTrue(verifying.visible);
        assertEquals("Verifying", verifying.title);
        assertEquals("", verifying.message);
        assertTrue(verifying.indeterminate);
        assertFalse(verifying.cancelable);
        assertEquals(UpdateDialogSpec.Action.NONE, verifying.positiveAction);
        assertEquals(UpdateDialogSpec.Action.NONE, verifying.negativeAction);

        UpdateDialogSpec verifyingZh = spec(UpdateState.VERIFYING, null, "0.0.83-ci.g4d2e1ab", true);
        assertEquals("校验中", verifyingZh.title);
    }

    @Test
    public void onlyCancellingDownloadAndInstallingDialogsCarryABodyMessage() {
        assertEquals("", spec(UpdateState.DOWNLOADING, null).message);
        assertFalse(
            UpdateDialogSpec.forUpdate(
                UpdateState.DOWNLOADING,
                null,
                "2026.12.1",
                8812544,
                42,
                true,
                true,
                false
            ).message.isEmpty()
        );
        assertEquals("", spec(UpdateState.VERIFYING, null).message);
        assertEquals("", spec(UpdateState.PERMISSION_REQUIRED, null).message);
        assertFalse(spec(UpdateState.INSTALLING, null).message.isEmpty());
        for (UpdateFailure failure : new UpdateFailure[] {
            UpdateFailure.DOWNLOAD,
            UpdateFailure.VERIFY,
            UpdateFailure.STORAGE,
            UpdateFailure.CONFLICT,
            UpdateFailure.PERMISSION,
            UpdateFailure.INSTALL
        }) {
            assertEquals(failure.name(), "", spec(UpdateState.ERROR, failure).message);
        }
    }

    @Test
    public void permissionRequiredOffersSettingsAndCancel() {
        UpdateDialogSpec permission = spec(UpdateState.PERMISSION_REQUIRED, null);
        assertEquals("Allow Neha to install updates", permission.title);
        assertEquals("", permission.message);
        assertEquals(UpdateDialogSpec.Action.OPEN_SETTINGS, permission.positiveAction);
        assertEquals("Open settings", permission.positive);
        assertEquals(UpdateDialogSpec.Action.CANCEL_PERMISSION, permission.negativeAction);
        assertEquals("Cancel", permission.negative);
    }

    @Test
    public void installingNamesTheShortTargetAndStaysClosable() {
        UpdateDialogSpec stable = spec(UpdateState.INSTALLING, null, "2026.12.4", false);
        assertTrue(stable.visible);
        assertTrue(stable.cancelable);
        assertEquals("Neha v2026.12.4", stable.title);
        assertEquals("Confirm installation in Android.", stable.message);
        assertEquals(UpdateDialogSpec.Action.NONE, stable.positiveAction);
        assertEquals("Close", stable.negative);
        assertEquals(UpdateDialogSpec.Action.CLOSE, stable.negativeAction);
        assertTrue(stable.indeterminate);

        UpdateDialogSpec nightly = spec(UpdateState.INSTALLING, null, "0.0.83-ci.g4d2e1ab", false);
        assertEquals("Neha #83", nightly.title);
        assertEquals("Confirm installation in Android.", nightly.message);

        UpdateDialogSpec nightlyZh = spec(UpdateState.INSTALLING, null, "0.0.83-ci.g4d2e1ab", true);
        assertEquals("Neha #83", nightlyZh.title);
        assertEquals("请在 Android 中确认安装", nightlyZh.message);
        assertEquals("关闭", nightlyZh.negative);
    }

    @Test
    public void transactionFailuresUseShortReasonTitlesAndManualDownloadLinks() {
        UpdateDialogSpec download = spec(UpdateState.ERROR, UpdateFailure.DOWNLOAD);
        assertEquals("Download failed. Check your connection and storage.", download.title);
        assertEquals("", download.message);
        assertEquals("Retry", download.positive);
        assertEquals(UpdateDialogSpec.Action.START_DOWNLOAD, download.positiveAction);
        assertEquals("Close", download.negative);
        assertEquals(UpdateDialogSpec.Action.NONE, download.neutralAction);

        UpdateDialogSpec verify = spec(UpdateState.ERROR, UpdateFailure.VERIFY);
        assertEquals("Verification failed. File deleted.", verify.title);
        assertEquals(UpdateDialogSpec.Action.START_DOWNLOAD, verify.positiveAction);

        UpdateDialogSpec storage = spec(UpdateState.ERROR, UpdateFailure.STORAGE);
        assertEquals("Not enough storage", storage.title);
        assertEquals(UpdateDialogSpec.Action.INSTALL, storage.positiveAction);
        assertEquals("Download manually ↗", storage.neutral);
        assertEquals(UpdateDialogSpec.Action.VIEW_RELEASES, storage.neutralAction);
        assertEquals("Close", storage.negative);

        UpdateDialogSpec install = spec(UpdateState.ERROR, UpdateFailure.INSTALL);
        assertEquals("Installation failed", install.title);
        assertEquals(UpdateDialogSpec.Action.INSTALL, install.positiveAction);
        assertEquals("Download manually ↗", install.neutral);
        assertEquals(UpdateDialogSpec.Action.VIEW_RELEASES, install.neutralAction);

        UpdateDialogSpec permission = spec(UpdateState.ERROR, UpdateFailure.PERMISSION);
        assertEquals("Can’t open install permission settings", permission.title);
        assertEquals(UpdateDialogSpec.Action.INSTALL, permission.positiveAction);
        assertEquals(UpdateDialogSpec.Action.NONE, permission.neutralAction);

        UpdateDialogSpec conflict = spec(UpdateState.ERROR, UpdateFailure.CONFLICT);
        assertEquals("Signature mismatch. Can’t update in place.", conflict.title);
        assertEquals("Download manually ↗", conflict.positive);
        assertEquals(UpdateDialogSpec.Action.VIEW_RELEASES, conflict.positiveAction);
        assertEquals("Close", conflict.negative);
        assertEquals(UpdateDialogSpec.Action.NONE, conflict.neutralAction);
    }

    @Test
    public void chineseFailureCopyUsesTheSameActionsAndShortReasons() {
        UpdateDialogSpec download = spec(UpdateState.ERROR, UpdateFailure.DOWNLOAD, "0.0.83-ci.g4d2e1ab", true);
        assertEquals("下载失败，请检查网络和存储空间", download.title);
        assertEquals("重试", download.positive);
        assertEquals("关闭", download.negative);

        UpdateDialogSpec verify = spec(UpdateState.ERROR, UpdateFailure.VERIFY, "0.0.83-ci.g4d2e1ab", true);
        assertEquals("校验失败，安装包已删除", verify.title);

        UpdateDialogSpec storage = spec(UpdateState.ERROR, UpdateFailure.STORAGE, "0.0.83-ci.g4d2e1ab", true);
        assertEquals("存储空间不足", storage.title);
        assertEquals("手动下载 ↗", storage.neutral);

        UpdateDialogSpec conflict = spec(UpdateState.ERROR, UpdateFailure.CONFLICT, "0.0.83-ci.g4d2e1ab", true);
        assertEquals("签名不一致，无法覆盖安装", conflict.title);
        assertEquals("手动下载 ↗", conflict.positive);

        UpdateDialogSpec permission = spec(UpdateState.ERROR, UpdateFailure.PERMISSION, "0.0.83-ci.g4d2e1ab", true);
        assertEquals("无法打开安装权限设置", permission.title);

        UpdateDialogSpec install = spec(UpdateState.ERROR, UpdateFailure.INSTALL, "0.0.83-ci.g4d2e1ab", true);
        assertEquals("安装失败", install.title);
        assertEquals("手动下载 ↗", install.neutral);
    }
}
