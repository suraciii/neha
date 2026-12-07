package ai.neha.android;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;

/** Receives only this app's explicit PackageInstaller result PendingIntent. */
public class UpdateInstallReceiver extends BroadcastReceiver {

    @Override
    public void onReceive(Context context, Intent intent) {
        if (intent == null || !PackageInstaller.EXTRA_STATUS.equals(intent.getAction())) return;
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        Intent confirmation = intent.getParcelableExtra(Intent.EXTRA_INTENT);
        AppUpdater.deliverInstallResult(context, status, confirmation);
    }
}
