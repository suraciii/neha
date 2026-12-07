package ai.neha.android;

/** Tracks whether the one update dialog is requested and currently attached. */
final class UpdateDialogLifecycle {

    private boolean requested;
    private boolean attached;

    void request() {
        requested = true;
    }

    void close() {
        requested = false;
        attached = false;
    }

    void shown() {
        attached = true;
    }

    void hidden() {
        attached = false;
    }

    boolean isRequested() {
        return requested;
    }

    boolean shouldCreate() {
        return requested && !attached;
    }
}
