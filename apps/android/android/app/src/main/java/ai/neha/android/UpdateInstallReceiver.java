package ai.neha.android;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;

/** Receives only this app's explicit PackageInstaller result PendingIntent. */
public class UpdateInstallReceiver extends BroadcastReceiver {

    static final String EXTRA_SESSION_ID = "ai.neha.android.install.SESSION_ID";

    @Override
    public void onReceive(Context context, Intent intent) {
        if (intent == null || !UpdatePolicy.acceptsInstallResult(intent.getAction(), intent.hasExtra(PackageInstaller.EXTRA_STATUS))) {
            return;
        }
        Context applicationContext = context.getApplicationContext();
        final Context application = applicationContext == null ? context : applicationContext;
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        int sessionId = intent.getIntExtra(EXTRA_SESSION_ID, -1);
        Intent confirmation = intent.getParcelableExtra(Intent.EXTRA_INTENT);
        if (AppUpdater.deliverInstallResult(sessionId, status, confirmation)) return;
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            if (confirmation != null) {
                try {
                    confirmation.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                    application.startActivity(confirmation);
                } catch (RuntimeException ignored) {
                    // With no live activity there is no dialog to update.
                }
            }
            return;
        }
        if (status == PackageInstaller.STATUS_SUCCESS || status == PackageInstaller.STATUS_FAILURE_CONFLICT) {
            // Keep the process alive while the cache cleanup runs; a bare thread
            // could be reclaimed before it finishes.
            PendingResult pending = goAsync();
            Thread cleanup = new Thread(
                () -> {
                    try {
                        AppUpdater.clearInstallCache(application);
                    } finally {
                        pending.finish();
                    }
                },
                "neha-update-cleanup"
            );
            cleanup.setDaemon(true);
            cleanup.start();
        }
    }
}
