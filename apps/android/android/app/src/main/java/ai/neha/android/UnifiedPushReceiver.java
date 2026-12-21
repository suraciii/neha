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
 * an active 128-bit registration token owned by this app. All Intent extras are
 * read defensively so malformed or unparcelable third-party broadcasts cannot
 * crash the receiver or leak {@link PendingResult}.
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
        final String action;
        final String token;
        final String endpoint;
        final byte[] messageBytes;
        try {
            action = intent.getAction();
            if (action == null) return;
            token = intent.getStringExtra("token");
            if (token == null || token.isEmpty()) return;
            if (ACTION_NEW_ENDPOINT.equals(action)) {
                endpoint = intent.getStringExtra("endpoint");
                messageBytes = null;
            } else if (ACTION_MESSAGE.equals(action)) {
                endpoint = null;
                byte[] payload = intent.getByteArrayExtra("bytesMessage");
                if (payload == null) {
                    String text = intent.getStringExtra("message");
                    if (text != null) payload = text.getBytes(StandardCharsets.UTF_8);
                }
                messageBytes = payload;
            } else if (
                ACTION_UNREGISTERED.equals(action) || ACTION_REGISTRATION_FAILED.equals(action)
            ) {
                endpoint = null;
                messageBytes = null;
            } else {
                return;
            }
        } catch (RuntimeException ignored) {
            // Defend against BadParcelableException or poisoned extras from external broadcasts.
            return;
        }

        Context appContext = context.getApplicationContext();
        PendingResult pending = goAsync();
        try {
            EXECUTOR.execute(() -> {
                try {
                    if (ACTION_NEW_ENDPOINT.equals(action)) {
                        UnifiedPushManager.onNewEndpoint(appContext, token, endpoint);
                    } else if (ACTION_MESSAGE.equals(action)) {
                        UnifiedPushManager.onMessage(appContext, token, messageBytes);
                    } else if (ACTION_UNREGISTERED.equals(action)) {
                        UnifiedPushManager.onUnregistered(appContext, token);
                    } else if (ACTION_REGISTRATION_FAILED.equals(action)) {
                        UnifiedPushManager.onRegistrationFailed(appContext, token);
                    }
                } finally {
                    pending.finish();
                }
            });
        } catch (RuntimeException rejected) {
            pending.finish();
        }
    }
}
