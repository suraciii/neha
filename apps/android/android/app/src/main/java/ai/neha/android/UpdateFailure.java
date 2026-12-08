package ai.neha.android;

/** The reasons an update check, download, or install failed. */
enum UpdateFailure {
    CHECK,
    DOWNLOAD,
    VERIFY,
    STORAGE,
    CONFLICT,
    INSTALL,
    INCOMPATIBLE,
    UNSUPPORTED,
    PERMISSION
}
