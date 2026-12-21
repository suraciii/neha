package ai.neha.android;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Receives UnifiedPush distributor broadcasts and hands them to
 * {@link UnifiedPushManager} off the main thread.
 *
 * <p>Every incoming message is authenticated by AEAD decryption in
 * {@link WebPushCrypto}, and every endpoint or lifecycle broadcast must match
 * an active 128-bit registration token owned by this app.
 */
public final class UnifiedPushReceiver extends BroadcastReceiver {

    static final String ACTION_NEW_ENDPOINT = "org.unifiedpush.android.connector.NEW_ENDPOINT";
    static final String ACTION_MESSAGE = "org.unifiedpush.android.connector.MESSAGE";
    static final String ACTION_UNREGISTERED = "org.unifiedpush.android.connector.UNREGISTERED";
    static final String ACTION_REGISTRATION_FAILED =
        "org.unifiedpush.android.connector.REGISTRATION_FAILED";

    private static final ExecutorService EXECUTOR = Executors.newSingleThreadExecutor(
        runnable -> {
            Thread thread = new Thread(runnable, "neha-unifiedpush");
            thread.setDaemon(true);
            return thread;
        }
    );

    @Override
    public void onReceive(Context context, Intent intent) {
        if (context == null || intent == null) return;
        String action = intent.getAction();
        if (action == null) return;
        String token = intent.getStringExtra("token");
        if (token == null || token.isEmpty()) return;

        Context appContext = context.getApplicationContext();
        PendingResult pending = goAsync();
        if (ACTION_NEW_ENDPOINT.equals(action)) {
            String endpoint = intent.getStringExtra("endpoint");
            EXECUTOR.execute(() -> {
                try {
                    UnifiedPushManager.onNewEndpoint(appContext, token, endpoint);
                } finally {
                    pending.finish();
                }
            });
            return;
        }
        if (ACTION_MESSAGE.equals(action)) {
            byte[] payload = intent.getByteArrayExtra("bytesMessage");
            if (payload == null) {
                String text = intent.getStringExtra("message");
                if (text != null) payload = text.getBytes(StandardCharsets.UTF_8);
            }
            byte[] messageBytes = payload;
            EXECUTOR.execute(() -> {
                try {
                    UnifiedPushManager.onMessage(appContext, token, messageBytes);
                } finally {
                    pending.finish();
                }
            });
            return;
        }
        if (ACTION_UNREGISTERED.equals(action)) {
            EXECUTOR.execute(() -> {
                try {
                    UnifiedPushManager.onUnregistered(appContext, token);
                } finally {
                    pending.finish();
                }
            });
            return;
        }
        if (ACTION_REGISTRATION_FAILED.equals(action)) {
            EXECUTOR.execute(() -> {
                try {
                    UnifiedPushManager.onRegistrationFailed(appContext, token);
                } finally {
                    pending.finish();
                }
            });
            return;
        }
        pending.finish();
    }
}
