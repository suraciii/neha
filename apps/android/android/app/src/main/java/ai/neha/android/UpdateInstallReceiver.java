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
        AppUpdater.ReceiptDisposition disposition = AppUpdater.deliverInstallResult(
            application,
            sessionId,
            status,
            confirmation
        );
        if (disposition != AppUpdater.ReceiptDisposition.FALLBACK) return;
        // No live updater owns this receipt: complete it here. A committed session
        // can outlive its Activity, so the persisted session routes it to fallback.
        UpdatePolicy.CommittedReceiptAction action = UpdatePolicy.committedReceiptAction(
            status == PackageInstaller.STATUS_PENDING_USER_ACTION,
            status == PackageInstaller.STATUS_FAILURE_ABORTED
        );
        if (action == UpdatePolicy.CommittedReceiptAction.START_CONFIRMATION) {
            if (confirmation != null) {
                try {
                    confirmation.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                    application.startActivity(confirmation);
                } catch (RuntimeException ignored) {
                    AppUpdater.clearCommittedInstallIfMatches(application, sessionId);
                }
            } else {
                AppUpdater.clearCommittedInstallIfMatches(application, sessionId);
            }
            return;
        }
        if (action == UpdatePolicy.CommittedReceiptAction.KEEP_VERIFIED_APK) {
            // A cancelled prompt keeps the verified APK for a later Install.
            if (AppUpdater.finishCommittedReceipt(application, sessionId, status)) return;
            AppUpdater.clearCommittedInstallIfMatches(application, sessionId);
            return;
        }
        if (status == PackageInstaller.STATUS_SUCCESS || status == PackageInstaller.STATUS_FAILURE_CONFLICT) {
            if (AppUpdater.finishCommittedReceipt(application, sessionId, status)) return;
            String version = AppUpdater.clearCommittedInstallIfMatches(application, sessionId);
            if (version == null) return;
            // Keep the process alive while the cache cleanup runs; a bare thread
            // could be reclaimed before it finishes. Only this receipt's version
            // is removed, so another downloaded version survives.
            PendingResult pending = goAsync();
            Thread cleanup = new Thread(
                () -> {
                    try {
                        AppUpdater.clearReceiptCache(application, version);
                    } finally {
                        pending.finish();
                    }
                },
                "neha-update-cleanup"
            );
            cleanup.setDaemon(true);
            cleanup.start();
            return;
        }
        // Every other terminal failure ends the committed session.
        if (AppUpdater.finishCommittedReceipt(application, sessionId, status)) return;
        AppUpdater.clearCommittedInstallIfMatches(application, sessionId);
    }
}
