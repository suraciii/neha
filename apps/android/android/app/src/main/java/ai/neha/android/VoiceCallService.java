package ai.neha.android;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import androidx.core.app.NotificationCompat;
import androidx.core.content.ContextCompat;
import java.util.UUID;

/**
 * Foreground service that keeps the app alive while a live voice
 * conversation runs in the Space WebView.
 *
 * <p>The page reports the conversation over the write-only {@code
 * nehaVoiceCall} channel ({@link VoiceCallSignal}); the shell starts this
 * service so the microphone and the Space's socket keep working while the app
 * is in the background. The notification carries one Hang up action delivered
 * straight to this service with a token only this process knows ({@link
 * #isHangUp(Intent)}). The service stops itself and asks the live activity to
 * tell the page to end the conversation, without launching an activity or
 * requiring the screen to be unlocked. The service holds no conversation content.
 *
 * <p>The service starts only while the app is in the foreground with the
 * microphone permission granted, as {@link VoiceCallLifecycle} decides. A
 * start Android refuses anyway (Android 12+ from the background, Android 14+
 * without {@code RECORD_AUDIO}) ends the service again; the conversation goes
 * on without keep-alive and the shell never crashes. If the system stops the
 * service while the conversation is live, the next resume asks again.
 */
public class VoiceCallService extends Service {

    static final String CHANNEL_ID = "neha_voice_call";
    /** The extra the notification's Hang up action carries: a process-private token, nothing else counts. */
    static final String EXTRA_HANG_UP = "ai.neha.android.extra.VOICE_CALL_HANG_UP";
    private static final int NOTIFICATION_ID = 0x4e564301;
    private static final int TAP_REQUEST_CODE = 0x4e564310;
    private static final int HANG_UP_REQUEST_CODE = 0x4e564320;

    /**
     * A secret only this process knows, so only the notification's own Hang up
     * action counts.
     */
    private static final String HANG_UP_TOKEN = UUID.randomUUID().toString();

    /** Whether {@code intent} is the notification's own Hang up action. */
    static boolean isHangUp(Intent intent) {
        if (intent == null) return false;
        try {
            return HANG_UP_TOKEN.equals(intent.getStringExtra(EXTRA_HANG_UP));
        } catch (RuntimeException poisoned) {
            return false;
        }
    }

    /** The live activity's side of a notification Hang up; main thread only. */
    interface HangUpListener {
        void onHangUp();
    }

    private static HangUpListener hangUpListener;

    /**
     * The start and stop bookkeeping, so that a stop arriving before the
     * service has called {@code startForeground()} is only remembered and
     * carried out right after the promotion; stopping it earlier makes the
     * system kill the app. Main thread only.
     */
    private static final VoiceCallServiceState STATE = new VoiceCallServiceState(
        new VoiceCallServiceState.Host() {
            @Override
            public void startForegroundService() {
                ContextCompat.startForegroundService(
                    appContext,
                    new Intent(appContext, VoiceCallService.class)
                );
            }

            @Override
            public void stopSelf(int startId) {
                VoiceCallService service = instance;
                if (service != null) service.stopSelf(startId);
            }
        }
    );

    /** The application context the last start() handed in; a process singleton. */
    private static Context appContext;
    /** The live instance, from onCreate to onDestroy. */
    private static VoiceCallService instance;

    private boolean foregroundStarted;

    /** Starts the keep-alive for a live conversation; idempotent. */
    static void start(Context context) {
        if (context == null) return;
        appContext = context.getApplicationContext();
        STATE.start();
    }

    /**
     * Ends the keep-alive; idempotent. A promoted service stops at once; one
     * that is still starting promotes first and stops right after.
     */
    static void stop() {
        STATE.stop();
    }

    /** Registers the activity that can dispatch the page's stop event. */
    static void setHangUpListener(HangUpListener listener) {
        hangUpListener = listener;
    }

    /** Unregisters an activity without clearing a newer activity's listener. */
    static void clearHangUpListener(HangUpListener listener) {
        if (hangUpListener == listener) hangUpListener = null;
    }

    @Override
    public void onCreate() {
        super.onCreate();
        instance = this;
        STATE.attached();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        // Promote before anything else, so a stop that already arrived is
        // carried out only after startForeground() has run.
        boolean stopAfterPromotion = STATE.promoted(startInForeground(), startId);
        if (isHangUp(intent)) {
            // The action starts this service directly. End the keep-alive even
            // when no activity is alive, then let the live WebView end the call
            // without bringing MainActivity forward or unlocking the screen.
            VoiceCallService.stop();
            HangUpListener listener = hangUpListener;
            if (listener != null) listener.onHangUp();
        }
        if (stopAfterPromotion) stopSelf(startId);
        // The page is gone with the process, so a killed service is not restarted.
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onDestroy() {
        if (instance == this) instance = null;
        STATE.detached();
        if (foregroundStarted) {
            try {
                stopForeground(STOP_FOREGROUND_REMOVE);
            } catch (RuntimeException ignored) {
                // Already stopped.
            }
        }
        super.onDestroy();
    }

    /** Promotes to foreground; false when Android refused, in which case the service must stop. */
    private boolean startInForeground() {
        try {
            Notification notification = buildNotification();
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
                );
            } else {
                startForeground(NOTIFICATION_ID, notification);
            }
            foregroundStarted = true;
            return true;
        } catch (RuntimeException refused) {
            // ForegroundServiceStartNotAllowedException (API 31+),
            // SecurityException without RECORD_AUDIO (API 34+), or a missing
            // microphone type permission on a newer release.
            foregroundStarted = false;
            return false;
        }
    }

    private void createNotificationChannel() {
        NotificationManager manager = getSystemService(NotificationManager.class);
        if (manager == null) return;
        NotificationChannel channel = new NotificationChannel(
            CHANNEL_ID,
            getString(R.string.voice_call_channel_name),
            NotificationManager.IMPORTANCE_LOW
        );
        channel.setDescription(getString(R.string.voice_call_channel_description));
        channel.setShowBadge(false);
        channel.setSound(null, null);
        channel.enableVibration(false);
        manager.createNotificationChannel(channel);
    }

    private Notification buildNotification() {
        createNotificationChannel();
        Intent launch = new Intent(this, MainActivity.class);
        launch.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent tapIntent = PendingIntent.getActivity(
            this,
            TAP_REQUEST_CODE,
            launch,
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );
        PendingIntent hangUpIntent = PendingIntent.getService(
            this,
            HANG_UP_REQUEST_CODE,
            new Intent(this, VoiceCallService.class).putExtra(EXTRA_HANG_UP, HANG_UP_TOKEN),
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );
        return new NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_launcher_monochrome)
            .setContentTitle(getString(R.string.voice_call_notification_title))
            .setContentText(getString(R.string.voice_call_notification_text))
            .setOngoing(true)
            .setSilent(true)
            .setShowWhen(false)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .setContentIntent(tapIntent)
            // Android 11+ shows an action by its title alone; older releases
            // show no icon for 0, the shell's one glyph-free choice.
            .addAction(0, getString(R.string.voice_call_hang_up), hangUpIntent)
            .build();
    }
}
