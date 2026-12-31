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
            case CHECKING:
                message = text("Checking for updates…", "正在检查更新…", chinese);
                negative = text("Close", "关闭", chinese);
                negativeAction = Action.CLOSE;
                indeterminate = true;
                break;
            case UP_TO_DATE:
                message = text("Up to date", "已是最新版本", chinese);
                positive = text("Close", "关闭", chinese);
                positiveAction = Action.CLOSE;
                break;
            case AVAILABLE:
                if (version != null) {
                    message = chinese
                        ? "Neha v" + version + " 可用（" + UpdatePolicy.formatSize(size) + "）"
                        : "Neha v" + version + " is available (" + UpdatePolicy.formatSize(size) + ")";
                    positive = text("Update", "更新", chinese);
                    positiveAction = Action.START_DOWNLOAD;
                    negative = text("Not now", "稍后", chinese);
                    negativeAction = Action.CLOSE;
                }
                break;
            case DOWNLOADING:
                message = cancelling
                    ? text("Cancelling…", "正在取消…", chinese)
                    : text("Downloading v" + version + " (" + progress + "%)", "正在下载 v" + version + "（" + progress + "%）", chinese);
                negative = text("Cancel", "取消", chinese);
                negativeAction = Action.CANCEL_DOWNLOAD;
                horizontal = true;
                cancelable = !cancelling;
                break;
            case VERIFYING:
                message = text("Verifying update…", "正在校验更新包…", chinese);
                indeterminate = true;
                cancelable = false;
                break;
            case PERMISSION_REQUIRED:
                message = text("Allow Neha to install app updates to continue", "允许 Neha 安装应用更新以继续", chinese);
                positive = text("Open settings", "前往设置", chinese);
                positiveAction = Action.OPEN_SETTINGS;
                negative = text("Cancel", "取消", chinese);
                negativeAction = Action.CANCEL_PERMISSION;
                break;
            case INSTALLING:
                message = text(
                    "Follow Android's prompt to install Neha v" + version + ".",
                    "请按 Android 提示安装 Neha v" + version + "。",
                    chinese
                );
                // Android may block the background confirmation activity, so the
                // dialog stays closable and the verified APK remains for a retry.
                indeterminate = true;
                negative = text("Close", "关闭", chinese);
                negativeAction = Action.CLOSE;
                break;
            case READY_TO_INSTALL:
                if (version != null) {
                    message = text("Neha v" + version + " is downloaded", "Neha v" + version + " 已下载", chinese);
                    positive = text("Install", "安装", chinese);
                    positiveAction = Action.INSTALL;
                    negative = text("Not now", "稍后", chinese);
                    negativeAction = Action.CLOSE;
                }
                break;
            case ERROR:
                title = text("Update", "更新", chinese);
                message = errorMessage(failure, chinese);
                if (failure == UpdateFailure.CHECK) {
                    positive = text("Retry", "重试", chinese);
                    positiveAction = Action.RETRY_CHECK;
                } else if (failure == UpdateFailure.DOWNLOAD || failure == UpdateFailure.VERIFY) {
                    positive = text("Retry", "重试", chinese);
                    positiveAction = Action.START_DOWNLOAD;
                } else if (failure == UpdateFailure.STORAGE
                    || failure == UpdateFailure.INSTALL
                    || failure == UpdateFailure.PERMISSION) {
                    positive = text("Retry", "重试", chinese);
                    positiveAction = Action.INSTALL;
                    if (failure == UpdateFailure.STORAGE || failure == UpdateFailure.INSTALL) {
                        neutral = text("View releases", "查看发布页", chinese);
                        neutralAction = Action.VIEW_RELEASES;
                    }
                } else {
                    positive = text("View releases", "查看发布页", chinese);
                    positiveAction = Action.VIEW_RELEASES;
                }
                negative = text("Close", "关闭", chinese);
                negativeAction = Action.CLOSE;
                break;
            case IDLE:
            default:
                break;
        }

        return new UpdateDialogSpec(
            requested && state != UpdateState.IDLE,
            title,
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

    private static String errorMessage(UpdateFailure failure, boolean chinese) {
        if (failure == UpdateFailure.CHECK) {
            return text(
                "Could not check for updates. Check your connection and try again.",
                "无法检查更新。请检查网络后重试。",
                chinese
            );
        }
        if (failure == UpdateFailure.DOWNLOAD) {
            return text(
                "The update could not be downloaded. Check your connection or free storage, then try again.",
                "无法下载更新包。请检查网络或释放存储空间后重试。",
                chinese
            );
        }
        if (failure == UpdateFailure.VERIFY) {
            return text("Update verification failed. The downloaded file was discarded.", "更新包校验失败，已删除下载的文件。", chinese);
        }
        if (failure == UpdateFailure.STORAGE) {
            return text(
                "Not enough storage to install the update. Free some space and try again.",
                "存储空间不足，无法安装更新。请释放空间后重试。",
                chinese
            );
        }
        if (failure == UpdateFailure.CONFLICT) {
            return text(
                "This build uses a different signature and cannot update in place",
                "当前安装包签名与官方版本不一致，无法直接覆盖更新",
                chinese
            );
        }
        if (failure == UpdateFailure.INCOMPATIBLE) {
            return text("This update requires a newer version of Android.", "此更新需要更高版本的 Android。", chinese);
        }
        if (failure == UpdateFailure.UNSUPPORTED) {
            return text(
                "Development builds and Nightly builds without an update feed do not update automatically.",
                "开发版和未配置更新源的每日构建不支持自动更新。",
                chinese
            );
        }
        if (failure == UpdateFailure.PERMISSION) {
            return text("Android could not open the install-permission screen.", "无法打开 Android 安装权限设置。", chinese);
        }
        return text(
            "Android could not install the update. Try again, or view the official releases.",
            "Android 无法安装更新。请重试或查看官方发布页。",
            chinese
        );
    }

    private static String text(String english, String chinese, boolean chineseLanguage) {
        return chineseLanguage ? chinese : english;
    }
}
