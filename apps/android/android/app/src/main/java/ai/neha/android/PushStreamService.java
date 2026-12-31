package ai.neha.android;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.Build;
import android.os.IBinder;
import androidx.core.app.NotificationCompat;
import androidx.core.content.ContextCompat;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Foreground service that keeps one HTTPS SSE stream per distinct relay URL.
 *
 * <p>All built-in Spaces that share a deployment relay are multiplexed on one
 * connection ({@link PushRelayProtocol#streamGroups}); a network callback
 * reconnects promptly when the phone changes networks, and reconnect attempts
 * back off exponentially with jitter. A 401/403/410 response marks the affected
 * records for reconnect instead of spinning forever.
 */
public class PushStreamService extends Service {

    static final String SERVICE_CHANNEL_ID = "neha_push_service";
    private static final int SERVICE_NOTIFICATION_ID = 0x4e505301;
    private static final int CONNECT_TIMEOUT_MS = 15_000;
    private static final int READ_TIMEOUT_MS = 5 * 60 * 1000;
    private static final int ACK_TIMEOUT_MS = 8_000;

    private final Object lock = new Object();
    private final Map<String, StreamLoop> loops = new HashMap<>();
    private Context appContext;
    private ConnectivityManager connectivityManager;
    private ConnectivityManager.NetworkCallback networkCallback;
    private boolean destroyed;
    private boolean foregroundStarted;
    private Network initialNetwork;
    private Network currentNetwork;

    /** Starts the foreground stream, scheduling a one-time poll if Android refuses. */
    static void start(Context context) {
        if (context == null) return;
        Context app = context.getApplicationContext();
        try {
            ContextCompat.startForegroundService(
                app,
                new Intent(app, PushStreamService.class)
            );
        } catch (RuntimeException refused) {
            // Android 12+ raises ForegroundServiceStartNotAllowedException for a
            // background start (for example from BOOT_COMPLETED); fall back to
            // one WorkManager poll instead of crashing.
            PushPollWorker.scheduleOneTime(app);
        }
    }

    static void stop(Context context) {
        if (context == null) return;
        Context app = context.getApplicationContext();
        try {
            app.stopService(new Intent(app, PushStreamService.class));
        } catch (RuntimeException ignored) {
            // Service was not running.
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        appContext = getApplicationContext();
        createNotificationChannel();
        connectivityManager = (ConnectivityManager) getSystemService(CONNECTIVITY_SERVICE);
        if (connectivityManager != null) {
            try {
                initialNetwork = connectivityManager.getActiveNetwork();
            } catch (RuntimeException ignored) {
                initialNetwork = null;
            }
            currentNetwork = initialNetwork;
            networkCallback = new ConnectivityManager.NetworkCallback() {
                @Override
                public void onAvailable(Network network) {
                    synchronized (lock) {
                        currentNetwork = network;
                        if (initialNetwork != null && initialNetwork.equals(network)) {
                            // registerDefaultNetworkCallback reports the existing
                            // network immediately; loops already start in
                            // onStartCommand, so swallow only that one callback.
                            // Starting offline leaves initialNetwork null, so the
                            // first real network return reconnects immediately.
                            initialNetwork = null;
                            return;
                        }
                        initialNetwork = null;
                    }
                    reconnectAll();
                }

                @Override
                public void onLost(Network network) {
                    synchronized (lock) {
                        if (currentNetwork != null && !currentNetwork.equals(network)) {
                            return;
                        }
                        currentNetwork = null;
                        initialNetwork = null;
                        if (destroyed || !foregroundStarted) return;
                        for (StreamLoop loop : loops.values()) loop.stop();
                        loops.clear();
                    }
                }

                @Override
                public void onCapabilitiesChanged(
                    Network network,
                    NetworkCapabilities capabilities
                ) {
                    // The default network callback is enough; no extra work.
                }
            };
            try {
                connectivityManager.registerDefaultNetworkCallback(networkCallback);
            } catch (RuntimeException refused) {
                networkCallback = null;
            }
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (destroyed) return START_NOT_STICKY;
        if (!startInForeground()) return START_NOT_STICKY;
        synchronized (lock) {
            if (destroyed) return START_NOT_STICKY;
            List<PushRelayProtocol.StreamGroup> groups = BuiltInPushManager.streamGroups(this);
            if (groups == null) {
                PushPollWorker.scheduleOneTime(this);
                return START_STICKY;
            }
            if (groups.isEmpty()) {
                stopSelf();
                return START_NOT_STICKY;
            }
            reconcileLocked(groups);
        }
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onDestroy() {
        destroyed = true;
        synchronized (lock) {
            for (StreamLoop loop : loops.values()) loop.stop();
            loops.clear();
        }
        if (connectivityManager != null && networkCallback != null) {
            try {
                connectivityManager.unregisterNetworkCallback(networkCallback);
            } catch (RuntimeException ignored) {
                // Callback was never registered.
            }
            networkCallback = null;
        }
        if (foregroundStarted) {
            try {
                stopForeground(STOP_FOREGROUND_REMOVE);
            } catch (RuntimeException ignored) {
                // Already stopped.
            }
        }
        super.onDestroy();
    }

    private boolean startInForeground() {
        try {
            Notification notification = buildNotification();
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                startForeground(
                    SERVICE_NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING
                );
            } else {
                startForeground(SERVICE_NOTIFICATION_ID, notification);
            }
            foregroundStarted = true;
            return true;
        } catch (RuntimeException refused) {
            // ForegroundServiceStartNotAllowedException (API 31+) or a missing
            // foregroundServiceType permission on a newer Android release.
            PushPollWorker.scheduleOneTime(this);
            stopSelf();
            return false;
        }
    }

    private void createNotificationChannel() {
        NotificationManager manager = getSystemService(NotificationManager.class);
        if (manager == null) return;
        NotificationChannel channel = new NotificationChannel(
            SERVICE_CHANNEL_ID,
            getString(R.string.push_service_channel_name),
            NotificationManager.IMPORTANCE_MIN
        );
        channel.setDescription(getString(R.string.push_service_channel_description));
        channel.setShowBadge(false);
        channel.setSound(null, null);
        channel.enableVibration(false);
        manager.createNotificationChannel(channel);
    }

    private Notification buildNotification() {
        Intent launch = new Intent(this, MainActivity.class);
        launch.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent tapIntent = PendingIntent.getActivity(
            this,
            0x50555348,
            launch,
            PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );
        return new NotificationCompat.Builder(this, SERVICE_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_launcher_monochrome)
            .setContentTitle(getString(R.string.push_service_notification_title))
            .setContentText(getString(R.string.push_service_notification_text))
            .setOngoing(true)
            .setSilent(true)
            .setShowWhen(false)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setContentIntent(tapIntent)
            .build();
    }

    private void reconnectAll() {
        synchronized (lock) {
            if (destroyed || !foregroundStarted) return;
            List<PushRelayProtocol.StreamGroup> groups = BuiltInPushManager.streamGroups(appContext);
            if (groups == null) {
                PushPollWorker.scheduleOneTime(appContext);
                return;
            }
            for (StreamLoop loop : loops.values()) loop.stop();
            loops.clear();
            if (groups.isEmpty()) {
                stopSelf();
                return;
            }
            reconcileLocked(groups);
        }
    }

    private void reconcileLocked(List<PushRelayProtocol.StreamGroup> groups) {
        Map<String, PushRelayProtocol.StreamGroup> desired = new LinkedHashMap<>();
        for (PushRelayProtocol.StreamGroup group : groups) {
            desired.put(groupKey(group), group);
        }
        List<String> stale = new ArrayList<>();
        for (String key : loops.keySet()) {
            if (!desired.containsKey(key)) stale.add(key);
        }
        for (String key : stale) {
            StreamLoop old = loops.remove(key);
            if (old != null) old.stop();
        }
        for (Map.Entry<String, PushRelayProtocol.StreamGroup> entry : desired.entrySet()) {
            if (!loops.containsKey(entry.getKey())) {
                StreamLoop loop = new StreamLoop(entry.getKey(), entry.getValue());
                loops.put(entry.getKey(), loop);
                loop.start();
            }
        }
    }

    private static String groupKey(PushRelayProtocol.StreamGroup group) {
        StringBuilder key = new StringBuilder(group.relayUrl);
        for (PushRelayProtocol.ChannelBinding binding : group.channels) {
            key.append('|')
                .append(binding.origin)
                .append(':')
                .append(binding.channelId)
                .append(':')
                .append(binding.streamToken);
        }
        return key.toString();
    }

    private final class StreamLoop {
        private final String key;
        private final PushRelayProtocol.StreamGroup group;
        private final PushBackoff backoff = new PushBackoff();
        private final Thread thread;
        private final Object connLock = new Object();
        private volatile boolean stopped;
        private HttpURLConnection activeConnection;

        StreamLoop(String key, PushRelayProtocol.StreamGroup group) {
            this.key = key;
            this.group = group;
            this.thread = new Thread(this::run, "neha-push-stream");
            this.thread.setDaemon(true);
        }

        void start() {
            thread.start();
        }

        void stop() {
            HttpURLConnection connection;
            synchronized (connLock) {
                stopped = true;
                connection = activeConnection;
                activeConnection = null;
            }
            if (connection != null) {
                try {
                    connection.disconnect();
                } catch (RuntimeException ignored) {
                    // Already closed.
                }
            }
            thread.interrupt();
        }

        private void run() {
            while (!stopped) {
                int outcome;
                try {
                    outcome = connectAndRead();
                } catch (RuntimeException failed) {
                    outcome = -1;
                }
                if (stopped) return;
                if (outcome == 401 || outcome == 403 || outcome == 410) {
                    if (BuiltInPushManager.handleGroupAuthError(appContext, group)) {
                        break;
                    }
                } else if (outcome == 404) {
                    BuiltInPushManager.markGroupStatus(
                        appContext,
                        group,
                        BuiltInPushManager.STATUS_FAILED
                    );
                    break;
                }
                long delay = backoff.nextDelayMs();
                try {
                    Thread.sleep(delay);
                } catch (InterruptedException interrupted) {
                    if (stopped) return;
                }
            }
            if (stopped) return;
            synchronized (lock) {
                if (stopped) return;
                if (loops.get(key) == this) loops.remove(key);
                if (destroyed) return;
                List<PushRelayProtocol.StreamGroup> current =
                    BuiltInPushManager.streamGroups(appContext);
                if (current == null) {
                    PushPollWorker.scheduleOneTime(appContext);
                    return;
                }
                if (current.isEmpty()) {
                    stopSelf();
                } else {
                    reconcileLocked(current);
                }
            }
        }

        private int connectAndRead() {
            HttpURLConnection conn = null;
            try {
                String relayOrigin = PushRelayProtocol.relayOrigin(group.relayUrl);
                if (relayOrigin == null) return 404;
                HttpURLConnection opened =
                    (HttpURLConnection) new URL(group.relayUrl + Endpoints.PushRelay.STREAM)
                        .openConnection();
                boolean alreadyStopped;
                synchronized (connLock) {
                    alreadyStopped = stopped;
                    if (!alreadyStopped) {
                        conn = opened;
                        activeConnection = opened;
                    }
                }
                if (alreadyStopped) {
                    try {
                        opened.disconnect();
                    } catch (RuntimeException ignored) {
                        // Already closed.
                    }
                    return 0;
                }
                conn.setRequestMethod("POST");
                conn.setInstanceFollowRedirects(false);
                conn.setConnectTimeout(CONNECT_TIMEOUT_MS);
                conn.setReadTimeout(READ_TIMEOUT_MS);
                conn.setRequestProperty("Accept", "text/event-stream");
                conn.setRequestProperty("Content-Type", "application/json");
                conn.setRequestProperty("Cache-Control", "no-cache");
                conn.setRequestProperty("Origin", relayOrigin);
                byte[] payload = PushRelayProtocol.buildStreamBody(group.channels)
                    .getBytes(StandardCharsets.UTF_8);
                conn.setDoOutput(true);
                conn.setFixedLengthStreamingMode(payload.length);
                try (OutputStream out = conn.getOutputStream()) {
                    out.write(payload);
                }
                int status = conn.getResponseCode();
                if (status != 200) return status;
                PushRelayProtocol.SseParser parser = new PushRelayProtocol.SseParser();
                List<PushRelayProtocol.SseEvent> events = new ArrayList<>();
                List<PushRelayProtocol.Ack> pendingAcks = new ArrayList<>();
                try (InputStream in = conn.getInputStream()) {
                    byte[] buffer = new byte[4096];
                    while (!stopped) {
                        int read = in.read(buffer);
                        if (read == -1) break;
                        parser.feed(buffer, 0, read, events);
                        if (events.isEmpty()) continue;
                        backoff.reset();
                        boolean shutdown = false;
                        for (PushRelayProtocol.SseEvent event : events) {
                            if (event.isComment()) {
                                if (event.isShutdown()) shutdown = true;
                                continue;
                            }
                            if (!event.isMessage()) continue;
                            if (
                                event.event != null
                                    && !event.event.isEmpty()
                                    && !"message".equals(event.event)
                            ) {
                                continue;
                            }
                            PushRelayProtocol.RelayMessage message =
                                PushRelayProtocol.parseMessage(event.data);
                            if (message == null) continue;
                            PushRelayProtocol.ChannelBinding binding =
                                group.channel(message.channelId);
                            if (binding == null) continue;
                            if (!BuiltInPushManager.deliverMessage(appContext, message)) {
                                continue;
                            }
                            pendingAcks.add(
                                new PushRelayProtocol.Ack(
                                    binding.channelId,
                                    binding.streamToken,
                                    message.id
                                )
                            );
                        }
                        events.clear();
                        if (!pendingAcks.isEmpty()) {
                            int ackStatus = flushAcks(pendingAcks, relayOrigin);
                            if (ackStatus == 0) {
                                pendingAcks.clear();
                            } else {
                                while (pendingAcks.size() > PushRelayProtocol.MAX_ACK_IDS) {
                                    pendingAcks.remove(0);
                                }
                                if (ackStatus == 401 || ackStatus == 403 || ackStatus == 410) {
                                    return ackStatus;
                                }
                            }
                        }
                        if (shutdown) return 0;
                    }
                }
                return 0;
            } catch (PushRelayProtocol.SseParseException oversized) {
                return -1;
            } catch (IOException | RuntimeException failed) {
                return -1;
            } finally {
                synchronized (connLock) {
                    if (activeConnection == conn) {
                        activeConnection = null;
                    }
                }
                if (conn != null) {
                    try {
                        conn.disconnect();
                    } catch (RuntimeException ignored) {
                        // Already closed.
                    }
                }
            }
        }

        private int flushAcks(List<PushRelayProtocol.Ack> acks, String relayOrigin) {
            for (String body : PushRelayProtocol.buildAckBodies(acks)) {
                HttpURLConnection conn = null;
                try {
                    conn = (HttpURLConnection) new URL(group.relayUrl + Endpoints.PushRelay.ACK)
                        .openConnection();
                    conn.setRequestMethod("POST");
                    conn.setInstanceFollowRedirects(false);
                    conn.setConnectTimeout(CONNECT_TIMEOUT_MS);
                    conn.setReadTimeout(ACK_TIMEOUT_MS);
                    conn.setRequestProperty("Accept", "application/json");
                    conn.setRequestProperty("Content-Type", "application/json");
                    conn.setRequestProperty("Origin", relayOrigin);
                    byte[] payload = body.getBytes(StandardCharsets.UTF_8);
                    conn.setDoOutput(true);
                    conn.setFixedLengthStreamingMode(payload.length);
                    try (OutputStream out = conn.getOutputStream()) {
                        out.write(payload);
                    }
                    int status = conn.getResponseCode();
                    if (status == 401 || status == 403 || status == 410) return status;
                    if (status < 200 || status >= 300) return -1;
                } catch (IOException | RuntimeException ignored) {
                    return -1;
                } finally {
                    if (conn != null) conn.disconnect();
                }
            }
            return 0;
        }
    }
}
