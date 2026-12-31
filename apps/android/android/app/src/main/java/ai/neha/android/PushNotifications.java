package ai.neha.android;

import android.Manifest;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Build;
import androidx.core.app.NotificationCompat;
import androidx.core.app.NotificationManagerCompat;
import androidx.core.content.ContextCompat;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.Locale;

/**
 * Shared notification channel, RFC 8291 decryption, and tap routing for both
 * notification transports (built-in Push Relay and UnifiedPush).
 *
 * <p>Both transports hand a ciphertext and the Space's subscription keys here;
 * this class never talks to the network and never knows which transport
 * delivered the message.
 */
final class PushNotifications {

    static final String EXTRA_PUSH_ORIGIN = "ai.neha.android.extra.PUSH_ORIGIN";
    static final String EXTRA_PUSH_PATH = "ai.neha.android.extra.PUSH_PATH";

    private static final String LEGACY_CHANNEL_ID = "neha_space_push";

    private PushNotifications() {}

    /** Decrypts one aes128gcm Web Push body and shows its notification, if valid. */
    static void deliver(
        Context context,
        String spaceOrigin,
        String privateKey,
        String p256dh,
        String auth,
        byte[] ciphertext
    ) {
        if (ciphertext == null || ciphertext.length == 0) return;
        if (privateKey == null || p256dh == null || auth == null) return;
        byte[] plaintext;
        try {
            plaintext = WebPushCrypto.decrypt(ciphertext, privateKey, p256dh, auth);
        } catch (GeneralSecurityException | RuntimeException rejected) {
            // AEAD rejection drops tampered or mismatched-key payloads silently.
            return;
        }
        PushPayload payload = PushPayload.parse(new String(plaintext, StandardCharsets.UTF_8));
        if (payload == null) return;
        showNotification(context, spaceOrigin, payload);
    }

    /**
     * Shows one notification; tapping it starts {@link MainActivity} with the
     * Space's origin, which opens the Space exactly as the user would. A
     * direct Space reconnects there, in the foreground; this path never starts
     * a bridge or touches a direct Space's credentials itself.
     */
    static void showNotification(Context context, String spaceOrigin, PushPayload payload) {
        if (
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                && ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS)
                    != PackageManager.PERMISSION_GRANTED
        ) {
            return;
        }
        ensureChannels(context);

        boolean chinese = isChineseLocale();
        String title = payload.notificationTitle(chinese);
        String body = payload.notificationBody(chinese);
        String safePath = payload.url();
        if (PushPayload.resolveTargetUrl(spaceOrigin, safePath) == null) {
            safePath = "/";
        }

        int id = PushPayload.notificationId(spaceOrigin, payload.tag());
        Intent launch = new Intent(context, MainActivity.class);
        launch.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        launch.putExtra(EXTRA_PUSH_ORIGIN, spaceOrigin);
        launch.putExtra(EXTRA_PUSH_PATH, safePath);

        PendingIntent tapIntent = PendingIntent.getActivity(
            context,
            id,
            launch,
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        NotificationCompat.Builder builder = new NotificationCompat.Builder(context, payload.channelId())
            .setSmallIcon(R.drawable.ic_launcher_monochrome)
            .setContentTitle(title)
            .setContentText(body)
            .setAutoCancel(true)
            .setPriority(NotificationCompat.PRIORITY_DEFAULT)
            .setContentIntent(tapIntent);

        try {
            NotificationManagerCompat.from(context).notify(id, builder.build());
        } catch (SecurityException ignored) {
            // Permission revoked between check and notify.
        }
    }

    private static void ensureChannels(Context context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return;
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        if (manager == null) return;

        NotificationChannel summon = new NotificationChannel(
            PushPayload.CHANNEL_SUMMON,
            context.getString(R.string.push_channel_summon_name),
            NotificationManager.IMPORTANCE_HIGH
        );
        summon.setDescription(context.getString(R.string.push_channel_summon_description));
        manager.createNotificationChannel(summon);

        NotificationChannel updates = new NotificationChannel(
            PushPayload.CHANNEL_UPDATES,
            context.getString(R.string.push_channel_updates_name),
            NotificationManager.IMPORTANCE_LOW
        );
        updates.setDescription(context.getString(R.string.push_channel_updates_description));
        manager.createNotificationChannel(updates);

        // Old installs created one default-importance channel; remove it so it
        // does not linger in system settings beside the two new channels.
        manager.deleteNotificationChannel(LEGACY_CHANNEL_ID);
    }

    static boolean isChineseLocale() {
        Locale locale = Locale.getDefault();
        return locale != null && "zh".equalsIgnoreCase(locale.getLanguage());
    }
}
