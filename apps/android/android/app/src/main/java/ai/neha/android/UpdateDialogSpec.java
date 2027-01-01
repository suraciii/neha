package ai.neha.android;

/**
 * The pure content and button decisions for the one native update dialog.
 *
 * <p>{@link AppUpdater} owns the dialog lifecycle and the Android views; this
 * class owns which title, copy, and actions the current state shows, so those
 * decisions are unit-tested without Android.
 */
final class UpdateDialogSpec {

    enum Action {
        NONE,
        CLOSE,
        CANCEL_DOWNLOAD,
        CANCEL_PERMISSION,
        RETRY_CHECK,
        START_DOWNLOAD,
        OPEN_SETTINGS,
        INSTALL,
        VIEW_RELEASES
    }

    final boolean visible;
    final String title;
    final String titleAccessibility;
    final String message;
    final String positive;
    final Action positiveAction;
    final String negative;
    final Action negativeAction;
    final String neutral;
    final Action neutralAction;
    final boolean indeterminate;
    final boolean horizontal;
    final boolean cancelable;

    private UpdateDialogSpec(
        boolean visible,
        String title,
        String titleAccessibility,
        String message,
        String positive,
        Action positiveAction,
        String negative,
        Action negativeAction,
        String neutral,
        Action neutralAction,
        boolean indeterminate,
        boolean horizontal,
        boolean cancelable
    ) {
        this.visible = visible;
        this.title = title;
        this.titleAccessibility = titleAccessibility;
        this.message = message;
        this.positive = positive;
        this.positiveAction = positiveAction;
        this.negative = negative;
        this.negativeAction = negativeAction;
        this.neutral = neutral;
        this.neutralAction = neutralAction;
        this.indeterminate = indeterminate;
        this.horizontal = horizontal;
        this.cancelable = cancelable;
    }

    static UpdateDialogSpec forUpdate(
        UpdateState state,
        UpdateFailure failure,
        String version,
        long size,
        int progress,
        boolean cancelling,
        boolean requested,
        boolean chinese
    ) {
        String title = "Neha";
        String titleAccessibility = "";
        String message = "";
        String positive = "";
        String negative = "";
        String neutral = "";
        Action positiveAction = Action.NONE;
        Action negativeAction = Action.NONE;
        Action neutralAction = Action.NONE;
        boolean indeterminate = false;
        boolean horizontal = false;
        boolean cancelable = true;

        switch (state) {
            case DOWNLOADING:
                title = "↓ " + appTarget(version) + "   " + progress + "%";
                titleAccessibility = text(
                    "Downloading " + appTarget(version) + " " + progress + "%",
                    "正在下载 " + appTarget(version) + " " + progress + "%",
                    chinese
                );
                if (cancelling) message = text("Cancelling…", "正在取消…", chinese);
                negative = text("Cancel", "取消", chinese);
                negativeAction = Action.CANCEL_DOWNLOAD;
                horizontal = true;
                cancelable = !cancelling;
                break;
            case VERIFYING:
                title = text("Verifying", "校验中", chinese);
                titleAccessibility = title;
                indeterminate = true;
                cancelable = false;
                break;
            case PERMISSION_REQUIRED:
                title = text("Allow Neha to install updates", "允许 Neha 安装更新", chinese);
                titleAccessibility = title;
                positive = text("Open settings", "前往设置", chinese);
                positiveAction = Action.OPEN_SETTINGS;
                negative = text("Cancel", "取消", chinese);
                negativeAction = Action.CANCEL_PERMISSION;
                break;
            case INSTALLING:
                title = appTarget(version);
                titleAccessibility = title;
                message = text("Confirm installation in Android.", "请在 Android 中确认安装", chinese);
                // Android may block the background confirmation activity, so the
                // dialog stays closable and the verified APK remains for a retry.
                indeterminate = true;
                negative = text("Close", "关闭", chinese);
                negativeAction = Action.CLOSE;
                break;
            case ERROR:
                if (!isTransactionFailure(failure)) break;
                title = failureCopy(failure, chinese);
                titleAccessibility = title;
                if (failure == UpdateFailure.DOWNLOAD || failure == UpdateFailure.VERIFY) {
                    positive = text("Retry", "重试", chinese);
                    positiveAction = Action.START_DOWNLOAD;
                    negative = text("Close", "关闭", chinese);
                    negativeAction = Action.CLOSE;
                } else if (failure == UpdateFailure.STORAGE || failure == UpdateFailure.INSTALL) {
                    positive = text("Retry", "重试", chinese);
                    positiveAction = Action.INSTALL;
                    neutral = text("Download manually ↗", "手动下载 ↗", chinese);
                    neutralAction = Action.VIEW_RELEASES;
                    negative = text("Close", "关闭", chinese);
                    negativeAction = Action.CLOSE;
                } else if (failure == UpdateFailure.PERMISSION) {
                    positive = text("Retry", "重试", chinese);
                    positiveAction = Action.INSTALL;
                    negative = text("Close", "关闭", chinese);
                    negativeAction = Action.CLOSE;
                } else if (failure == UpdateFailure.CONFLICT) {
                    positive = text("Download manually ↗", "手动下载 ↗", chinese);
                    positiveAction = Action.VIEW_RELEASES;
                    negative = text("Close", "关闭", chinese);
                    negativeAction = Action.CLOSE;
                } else {
                    negative = text("Close", "关闭", chinese);
                    negativeAction = Action.CLOSE;
                }
                break;
            case CHECKING:
            case UP_TO_DATE:
            case AVAILABLE:
            case READY_TO_INSTALL:
            case IDLE:
            default:
                break;
        }

        return new UpdateDialogSpec(
            requested && isTransactionDialog(state, failure),
            title,
            titleAccessibility,
            message,
            positive,
            positiveAction,
            negative,
            negativeAction,
            neutral,
            neutralAction,
            indeterminate,
            horizontal,
            cancelable
        );
    }

    private static boolean isTransactionDialog(UpdateState state, UpdateFailure failure) {
        if (state == UpdateState.DOWNLOADING
            || state == UpdateState.VERIFYING
            || state == UpdateState.PERMISSION_REQUIRED
            || state == UpdateState.INSTALLING) {
            return true;
        }
        return state == UpdateState.ERROR && isTransactionFailure(failure);
    }

    private static boolean isTransactionFailure(UpdateFailure failure) {
        return failure == UpdateFailure.DOWNLOAD
            || failure == UpdateFailure.VERIFY
            || failure == UpdateFailure.STORAGE
            || failure == UpdateFailure.CONFLICT
            || failure == UpdateFailure.PERMISSION
            || failure == UpdateFailure.INSTALL;
    }

    private static String failureCopy(UpdateFailure failure, boolean chinese) {
        if (failure == UpdateFailure.CHECK) {
            return text("Check failed. Check your connection.", "检查失败，请检查网络", chinese);
        }
        if (failure == UpdateFailure.INCOMPATIBLE) {
            return text("A newer Android version is required.", "需要更高版本的 Android", chinese);
        }
        if (failure == UpdateFailure.DOWNLOAD) {
            return text(
                "Download failed. Check your connection and storage.",
                "下载失败，请检查网络和存储空间",
                chinese
            );
        }
        if (failure == UpdateFailure.VERIFY) {
            return text("Verification failed. File deleted.", "校验失败，安装包已删除", chinese);
        }
        if (failure == UpdateFailure.STORAGE) {
            return text("Not enough storage", "存储空间不足", chinese);
        }
        if (failure == UpdateFailure.CONFLICT) {
            return text(
                "Signature mismatch. Can’t update in place.",
                "签名不一致，无法覆盖安装",
                chinese
            );
        }
        if (failure == UpdateFailure.UNSUPPORTED) {
            return text("Auto-update unavailable", "不支持自动更新", chinese);
        }
        if (failure == UpdateFailure.PERMISSION) {
            return text(
                "Can’t open install permission settings",
                "无法打开安装权限设置",
                chinese
            );
        }
        return text("Installation failed", "安装失败", chinese);
    }

    private static String appTarget(String version) {
        if (version == null || version.isEmpty()) return "Neha";
        return UpdatePolicy.appTarget(version);
    }

    private static String text(String english, String chinese, boolean chineseLanguage) {
        return chineseLanguage ? chinese : english;
    }
}
