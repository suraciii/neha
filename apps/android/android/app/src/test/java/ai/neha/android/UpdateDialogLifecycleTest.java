package ai.neha.android;

import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class UpdateDialogLifecycleTest {

    @Test
    public void backClosesTheAttachedDialogAndTheNextActionRecreatesIt() {
        UpdateDialogLifecycle lifecycle = new UpdateDialogLifecycle();
        lifecycle.request();
        assertTrue(lifecycle.shouldCreate());
        lifecycle.shown();
        assertFalse(lifecycle.shouldCreate());

        lifecycle.close();
        assertFalse(lifecycle.isRequested());
        assertFalse(lifecycle.shouldCreate());

        lifecycle.request();
        assertTrue(lifecycle.isRequested());
        assertTrue(lifecycle.shouldCreate());
    }

    @Test
    public void closingAnAlreadyClosedDialogIsIdempotent() {
        UpdateDialogLifecycle lifecycle = new UpdateDialogLifecycle();
        lifecycle.close();
        lifecycle.close();
        assertFalse(lifecycle.isRequested());
        assertFalse(lifecycle.shouldCreate());
    }
}
