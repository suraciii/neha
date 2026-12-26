package ai.neha.android;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/**
 * Restores built-in notification delivery after a reboot or app update.
 *
 * <p>On Android 15+ a boot broadcast may not start some foreground service
 * types; {@link PushStreamService#start} catches the refusal and schedules a
 * one-time WorkManager poll instead. This receiver never lets a restoration
 * failure crash the broadcast.
 */
public class PushBootReceiver extends BroadcastReceiver {

    @Override
    public void onReceive(Context context, Intent intent) {
        if (context == null || intent == null) return;
        String action = intent.getAction();
        if (
            !Intent.ACTION_BOOT_COMPLETED.equals(action)
                && !Intent.ACTION_MY_PACKAGE_REPLACED.equals(action)
        ) {
            return;
        }
        try {
            BuiltInPushManager.onBoot(context.getApplicationContext());
        } catch (RuntimeException ignored) {
            // Boot or package replacement must never crash; WorkManager will retry.
        }
    }
}
