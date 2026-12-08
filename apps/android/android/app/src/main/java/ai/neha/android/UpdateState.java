package ai.neha.android;

/**
 * The states of one shell update check, download, and install.
 *
 * <p>These states are plain Java so the update rules and the dialog decisions
 * stay testable without Android.
 */
enum UpdateState {
    IDLE,
    CHECKING,
    UP_TO_DATE,
    AVAILABLE,
    DOWNLOADING,
    VERIFYING,
    PERMISSION_REQUIRED,
    INSTALLING,
    READY_TO_INSTALL,
    ERROR
}
