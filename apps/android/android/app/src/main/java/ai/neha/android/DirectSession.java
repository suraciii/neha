package ai.neha.android;

import android.content.Context;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.webkit.CookieManager;
import java.io.File;
import java.io.IOException;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ThreadFactory;

/**
 * Runs the local bridge of the direct Space on screen, and nothing else.
 *
 * <p>This is the one place the shell meets the native direct-access library
 * ({@link DirectBridgeFacade}), Android's cookie jar, and the foreground
 * lifecycle. Every library call runs on one background thread in the order
 * the {@link DirectLifecycle} asks for it; every decision and every cookie
 * write happens on the main thread. The bridge's gate cookie reaches the jar
 * for the exact bridge origin through {@link BridgeGate} and is never handed
 * to a page, a plugin call, or a download the bridge does not answer.
 *
 * <p>A push notification never reaches this class from the background: it
 * starts the activity, and the activity opens the Space exactly as the user
 * would, so the bridge only ever comes up with the app in the foreground.
 */
final class DirectSession implements DirectLifecycle.Host {

    /** What the shell does with the page a bridge serves. */
    interface View {
        /** Loads {@code pageUrl}, an address under {@code bridge}'s origin, in the Space WebView. */
        void loadBridgePage(BridgeInfo bridge, String pageUrl);

        /** The requested direct Space could not open; the shell shows its retry page. */
        void bridgeFailed(String peerOrigin);
    }

    /** A short foreground bridge used by a shell operation such as push registration. */
    interface BridgeCallback {
        void ready(BridgeInfo bridge, String cookieHeader);

        void unavailable();
    }

    /** How a native pairing ended; exactly one call, on the main thread. */
    interface PairCallback {
        /** The Space is paired and its record saved; the shell may open it. */
        void paired(String peerOrigin, String displayName);

        /** The user declined the native confirmation. */
        void cancelled();

        /** The pairing was refused; {@code messageRes} names the user's words. */
        void refused(int messageRes);
    }

    private static final String TAG = "NehaDirect";
    private static final String IDENTITY_FILE = "p2p-peer.key";

    private final Context context;
    private final SpaceStore store;
    private final DirectBridgeFacade facade;
    private final DirectLifecycle lifecycle;
    private final ExecutorService io;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final BridgeGate.CookieJar jar = (url, header) -> {
        try {
            CookieManager.getInstance().setCookie(url, header);
            return true;
        } catch (RuntimeException refused) {
            return false;
        }
    };
    private final String identityPath;
    private final Runnable graceTimer = this::onGraceTimer;
    /** A foreground bridge's next grant check; canceled with the bridge. */
    private Runnable renewalTimer;

    private View view;
    private BridgeInfo active;
    private String activeOrigin;
    private DirectRecord activeRecord;
    private boolean starting;
    private String queuedStart;
    private String currentPage;
    private BridgeCallback bridgeCallback;
    private String bridgeCallbackOrigin;
    private volatile boolean closed;

    DirectSession(Context context, SpaceStore store, DirectBridgeFacade facade, View view) {
        this.context = context.getApplicationContext() == null ? context : context.getApplicationContext();
        this.store = store;
        this.facade = facade;
        this.view = view;
        this.lifecycle = new DirectLifecycle(this);
        this.identityPath = new File(this.context.getNoBackupFilesDir(), IDENTITY_FILE).getAbsolutePath();
        this.io = Executors.newSingleThreadExecutor(daemonThread());
        store.pruneDirectRecords();
    }

    /**
     * The facade a build uses. {@code androidContext} initializes the native
     * resolver before any FFI call; a build without that initialization or the
     * native direct-access library gets the unavailable one.
     */
    static DirectBridgeFacade facade(Object androidContext) {
        return NativeDirectBridgeFacade.load(androidContext);
    }

    boolean available() {
        return facade.available();
    }

    /** Whether {@code url} names a saved direct Space, by its peer origin or its bridge. */
    boolean isDirect(String url) {
        String origin = peerOriginOf(url);
        if (origin == null) return false;
        return store.spaces().isDirect(origin) && store.hasDirectRecord(origin);
    }

    /** Whether {@code url} is a page of the bridge that is running right now. */
    boolean isBridgeUrl(String url) {
        return active != null && BridgeGate.requestCookieHeader(active, null, url) != null;
    }

    /** Whether {@code url} is a page of {@code origin}'s running bridge. */
    boolean isBridgePage(String url, String origin) {
        return origin != null && origin.equals(activeOrigin) && isBridgeUrl(url);
    }

    /** The peer origin a bridge page or a peer page names, or null. */
    String peerOriginOf(String url) {
        if (isBridgeUrl(url)) return activeOrigin;
        return SpaceAddress.originOf(url);
    }

    /**
     * The same page written under the Space's canonical origin, so the shell
     * remembers a bridge-independent address across restarts. Any other URL
     * is returned unchanged.
     */
    String toPeerUrl(String url) {
        if (!isBridgeUrl(url)) return url;
        String rest = url.substring(active.url().length());
        return activeOrigin + (rest.isEmpty() ? "/" : rest);
    }

    /** The name the chooser and dialogs show for a direct Space, or null. */
    String displayName(String url) {
        String origin = peerOriginOf(url);
        return origin == null ? null : store.spaces().directName(origin);
    }

    /** Opens a page of a direct Space, named by its peer origin. */
    void open(String peerPageUrl) {
        String origin = SpaceAddress.originOf(peerPageUrl);
        if (origin == null) return;
        currentPage = peerPageUrl;
        lifecycle.want(origin);
        if (active != null && lifecycle.isRunning(origin)) loadCurrentPage();
    }

    /**
     * Opens a temporary foreground bridge without loading a page. The caller
     * must finish with {@link #leave()}; the callback always runs on the main
     * thread and receives capabilities that must never leave the shell.
     */
    void withBridge(String peerOrigin, BridgeCallback callback) {
        if (callback == null) return;
        String origin = SpaceAddress.originOf(peerOrigin);
        if (closed || !lifecycle.isForeground() || origin == null || !store.spaces().isDirect(origin)
            || !store.hasDirectRecord(origin) || bridgeCallback != null) {
            main.post(callback::unavailable);
            return;
        }
        if (origin.equals(activeOrigin) && lifecycle.isRunning(origin)) {
            BridgeInfo current = active;
            String cookies = BridgeGate.requestCookieHeader(current, activeRecord, current.url());
            main.post(() -> callback.ready(current, cookies));
            return;
        }
        bridgeCallback = callback;
        bridgeCallbackOrigin = origin;
        currentPage = null;
        lifecycle.want(origin);
    }

    /** Ends a temporary shell bridge unless the user has opened a Space in the meantime. */
    void finishTemporaryBridge(String origin) {
        if (currentPage == null && origin != null && origin.equals(lifecycle.wanted())) leave();
    }

    /** Remembers where the user navigated, for the next restart of the bridge. */
    void notePage(String url) {
        String peer = toPeerUrl(url);
        String origin = SpaceAddress.originOf(peer);
        if (origin != null && origin.equals(lifecycle.wanted())) currentPage = peer;
    }

    void appForeground() {
        lifecycle.appForeground();
    }

    void appBackground() {
        lifecycle.appBackground();
    }

    /** The direct Space is no longer on screen: stop its bridge now. */
    void leave() {
        currentPage = null;
        queuedStart = null;
        failBridgeCallback();
        lifecycle.leave();
    }

    boolean isRunning() {
        return active != null && lifecycle.isRunning(activeOrigin);
    }

    /** The Cookie header a native request to a bridge page may carry, or null. */
    String cookieHeaderFor(String url) {
        return BridgeGate.requestCookieHeader(active, activeRecord, url);
    }

    /** The running bridge {@code url} belongs to, or null. */
    BridgeInfo bridgeFor(String url) {
        return isBridgeUrl(url) ? active : null;
    }

    /** The running bridge for one canonical peer origin, or null. */
    BridgeInfo bridgeForOrigin(String origin) {
        return origin != null && origin.equals(activeOrigin) ? active : null;
    }

    /** The Cookie header for native requests to one running direct Space, or null. */
    String cookieHeaderForOrigin(String origin) {
        BridgeInfo bridge = bridgeForOrigin(origin);
        return bridge == null ? null : BridgeGate.requestCookieHeader(bridge, activeRecord, bridge.url());
    }

    /** Pairs this device with a connect code; the callback runs on the main thread. */
    void pair(String code, PairCallback callback) {
        if (closed) {
            main.post(() -> callback.refused(R.string.direct_pair_failed));
            return;
        }
        String deviceName = deviceName();
        io.execute(
            () -> {
                int refusal;
                String peerOrigin = null;
                String name = null;
                try {
                    DirectPairing pairing = facade.pair(code, deviceName, identityPath);
                    peerOrigin = pairing.record().peerOrigin();
                    name = pairing.displayName();
                    refusal = store.saveDirectRecord(pairing.record())
                        ? 0
                        : R.string.direct_pair_failed;
                } catch (DirectBridgeFacade.DirectException refused) {
                    refusal = messageFor(refused.refusal());
                } catch (RuntimeException failed) {
                    refusal = R.string.direct_pair_failed;
                }
                final int refused = refusal;
                final String origin = peerOrigin;
                final String displayName = name;
                main.post(
                    () -> {
                        if (refused != 0) callback.refused(refused);
                        else callback.paired(origin, displayName);
                    }
                );
            }
        );
    }

    /**
     * Forgets a direct Space's pairing. The record goes first, then, when it
     * was this device's last direct Space, the library forgets the identity
     * the pairings lived under. The bridge cookies go with the Space.
     */
    void forget(String peerOrigin, Runnable done) {
        DirectRecord forgotten = peerOrigin == null ? null : store.directRecord(peerOrigin);
        if (peerOrigin != null && peerOrigin.equals(activeOrigin)) {
            expireActive(true);
            lifecycle.leave();
        } else if (peerOrigin != null && BridgeGate.clearSessionForPeer(peerOrigin, forgotten, jar)) {
            // The bridge may already be stopped (chooser leave clears only its
            // gate). Cookies are host-scoped, so clear the session by peer too.
            CookieManager.getInstance().flush();
        }
        io.execute(
            () -> {
                store.forgetDirectRecord(peerOrigin);
                List<String> remaining = store.directOrigins();
                if (remaining.isEmpty()) facade.forgetPeer(identityPath);
                main.post(done);
            }
        );
    }

    /** The activity is going away: the bridge must not outlive it. */
    void close() {
        if (closed) return;
        closed = true;
        queuedStart = null;
        failBridgeCallback();
        main.removeCallbacks(graceTimer);
        cancelRenewalTimer();
        lifecycle.leave();
        // Queue the stop behind any start already in flight. Shutting the
        // executor down first would leave a late bridge with no way to stop it.
        io.execute(
            () -> {
                try {
                    facade.stop();
                } finally {
                    io.shutdown();
                }
            }
        );
    }

    // --- DirectLifecycle.Host: all on the main thread ---

    @Override
    public void startBridge(String peerOrigin) {
        if (closed) return;
        if (starting) {
            // One library start at a time, so a stale one can be stopped
            // before the next begins.
            queuedStart = peerOrigin;
            return;
        }
        starting = true;
        io.execute(
            () -> {
                DirectRecord record = store.directRecord(peerOrigin);
                BridgeInfo bridge = null;
                DirectRecord with = null;
                if (record != null) {
                    try {
                        bridge = facade.start(record.target().toJson(), identityPath);
                        with = record;
                    } catch (DirectBridgeFacade.DirectException | RuntimeException failed) {
                        bridge = null;
                    }
                }
                BridgeInfo started = bridge;
                DirectRecord owner = with;
                main.post(() -> settled(started, peerOrigin, owner));
            }
        );
    }

    @Override
    public void stopBridge(String peerOrigin) {
        if (starting) {
            // The start in flight is stopped when it reports.
            return;
        }
        expireActive(false);
        io.execute(facade::stop);
    }

    @Override
    public void scheduleStop(long delayMs) {
        main.postDelayed(graceTimer, delayMs);
    }

    @Override
    public void cancelStop() {
        main.removeCallbacks(graceTimer);
    }

    // --- internals ---

    private void settled(BridgeInfo bridge, String peerOrigin, DirectRecord record) {
        starting = false;
        if (closed) {
            // close() queued the native stop behind this start.
            return;
        }
        if (bridge == null) {
            lifecycle.startFailed(peerOrigin);
            failBridgeCallback(peerOrigin);
            notifyBridgeFailed(peerOrigin);
            drain();
            return;
        }
        if (record == null || !record.peerOrigin().equals(bridge.peerOrigin())) {
            // The library answered for another Space than the one asked for.
            io.execute(facade::stop);
            lifecycle.startFailed(peerOrigin);
            failBridgeCallback(peerOrigin);
            notifyBridgeFailed(peerOrigin);
            drain();
            return;
        }
        if (!lifecycle.started(peerOrigin)) {
            io.execute(facade::stop);
            failBridgeCallback(peerOrigin);
            drain();
            return;
        }
        active = bridge;
        activeOrigin = peerOrigin;
        activeRecord = record;
        // Flush the old jar before adding the in-memory gate. The gate and the
        // mirrored session are persisted by DirectRecord, not by CookieManager.
        CookieManager.getInstance().flush();
        if (!BridgeGate.install(bridge, record, jar)) {
            expireActive(false);
            io.execute(facade::stop);
            lifecycle.lost(peerOrigin);
            failBridgeCallback(peerOrigin);
            notifyBridgeFailed(peerOrigin);
            drain();
            return;
        }
        deliverBridgeCallback();
        loadCurrentPage();
        renewRelayGrant(bridge, record);
        drain();
    }

    /** How long one relay grant renewal through the bridge may take. */
    private static final int RENEW_TIMEOUT_MS = 15_000;
    /** The longest wait between foreground checks, so a sleeping device or a
     * wall-clock jump cannot skip the renewal threshold. */
    private static final long RENEW_CHECK_MS = 12L * 60 * 60 * 1000;
    /** Retry delay after a failed renewal; the bridge itself keeps running. */
    private static final long RENEW_RETRY_MS = 15L * 60 * 1000;

    /**
     * Renews a relay grant close to expiry without disturbing the running bridge.
     *
     * <p>The Space is asked through the bridge that just came up, with the
     * cookies a page of that Space carries. A renewed grant is saved to the
     * record first and then applied to the live bridge, so the next start and
     * the current connection both use it. A grant that is not due yet schedules
     * the next check while the app stays in the foreground. Failure is noted at
     * debug level and retried later; the bridge and the page keep running.
     */
    private void renewRelayGrant(BridgeInfo bridge, DirectRecord record) {
        cancelRenewalTimer();
        long now = System.currentTimeMillis() / 1000;
        String token = record.target().relayToken();
        if (!DirectGrant.needsRenewal(token, now)) {
            long delay = DirectGrant.renewalDelayMillis(token, now);
            if (delay > 0) scheduleRenewal(bridge, delay);
            return;
        }
        String cookies = BridgeGate.requestCookieHeader(bridge, record, bridge.url());
        String origin = activeOrigin;
        io.execute(
            () -> {
                String renewed;
                try {
                    renewed = DirectGrant.renew(
                        bridge, cookies, BridgeHttp.loopbackOpener(), RENEW_TIMEOUT_MS);
                } catch (IOException | RuntimeException failed) {
                    Log.d(TAG, "relay grant not renewed: " + failed.getClass().getSimpleName());
                    retryRenewal(bridge, record, origin);
                    return;
                }
                if (renewed == null) {
                    Log.d(TAG, "the Space issued no renewed relay grant");
                    retryRenewal(bridge, record, origin);
                    return;
                }
                DirectRecord updated = record.withTarget(record.target().withRelayToken(renewed));
                if (!store.replaceDirectRecord(updated)) {
                    Log.d(TAG, "the renewed relay grant was not saved");
                    retryRenewal(bridge, record, origin);
                    return;
                }
                facade.applyGrant(updated.target().toJson(), renewed);
                main.post(() -> {
                    if (origin == null || !origin.equals(activeOrigin)) return;
                    activeRecord = updated;
                    long delay = DirectGrant.renewalDelayMillis(
                        renewed, System.currentTimeMillis() / 1000);
                    if (delay > 0) scheduleRenewal(bridge, delay);
                });
            }
        );
    }

    /** Schedules the next grant check for the currently active bridge. */
    private void scheduleRenewal(BridgeInfo bridge, long delayMs) {
        cancelRenewalTimer();
        if (closed || delayMs <= 0) return;
        String origin = activeOrigin;
        Runnable task = new Runnable() {
            @Override
            public void run() {
                renewalTimer = null;
                if (closed || active != bridge) return;
                if (origin == null || !origin.equals(activeOrigin) || activeRecord == null) return;
                renewRelayGrant(bridge, activeRecord);
            }
        };
        renewalTimer = task;
        // A foreground bridge is checked at least twice a day; a sleeping
        // device simply re-evaluates the wall clock on the next check.
        main.postDelayed(task, Math.min(delayMs, RENEW_CHECK_MS));
    }

    private void retryRenewal(BridgeInfo bridge, DirectRecord record, String origin) {
        if (DirectGrant.grantExpiry(record.target().relayToken()) == null) return;
        main.post(
            () -> {
                if (closed || active != bridge) return;
                if (origin != null && origin.equals(activeOrigin)) scheduleRenewal(bridge, RENEW_RETRY_MS);
            }
        );
    }

    private void cancelRenewalTimer() {
        Runnable pending = renewalTimer;
        renewalTimer = null;
        if (pending != null) main.removeCallbacks(pending);
    }

    private void notifyBridgeFailed(String origin) {
        View target = view;
        if (!closed && target != null && currentPage != null && origin.equals(lifecycle.wanted())) {
            target.bridgeFailed(origin);
        }
    }

    private void deliverBridgeCallback() {
        BridgeCallback callback = bridgeCallback;
        if (callback == null || active == null) return;
        bridgeCallback = null;
        bridgeCallbackOrigin = null;
        callback.ready(active, BridgeGate.requestCookieHeader(active, activeRecord, active.url()));
    }

    private void failBridgeCallback() {
        BridgeCallback callback = bridgeCallback;
        if (callback == null) return;
        bridgeCallback = null;
        bridgeCallbackOrigin = null;
        main.post(callback::unavailable);
    }

    private void failBridgeCallback(String origin) {
        if (bridgeCallback == null || bridgeCallbackOrigin == null || !bridgeCallbackOrigin.equals(origin)) return;
        failBridgeCallback();
    }

    private void drain() {
        if (closed) return;
        String next = queuedStart;
        if (next == null) return;
        queuedStart = null;
        startBridge(next);
    }

    private void loadCurrentPage() {
        View target = view;
        if (target == null || active == null || currentPage == null) return;
        if (!activeOrigin.equals(SpaceAddress.originOf(currentPage))) return;
        target.loadBridgePage(active, active.url() + rest(currentPage));
    }

    private void onGraceTimer() {
        lifecycle.timerFired();
    }

    /** Expires the bridge cookies on the main thread; the gate always, the session when forgotten. */
    private void expireActive(boolean session) {
        cancelRenewalTimer();
        if (active == null) return;
        if (session) BridgeGate.clearAll(active, activeRecord, jar);
        else BridgeGate.clearGate(active, jar);
        CookieManager.getInstance().flush();
        active = null;
        activeOrigin = null;
        activeRecord = null;
    }

    private static String rest(String peerPageUrl) {
        String origin = SpaceAddress.originOf(peerPageUrl);
        if (origin == null) return "/";
        String rest = peerPageUrl.substring(origin.length());
        return rest.isEmpty() ? "/" : rest;
    }

    private static int messageFor(DirectBridgeFacade.Refusal refusal) {
        switch (refusal) {
            case UNAVAILABLE:
                return R.string.direct_pair_unavailable;
            case REFUSED:
                return R.string.direct_pair_refused;
            default:
                return R.string.direct_pair_failed;
        }
    }

    private static String deviceName() {
        String model = Build.MODEL == null ? "" : Build.MODEL.trim();
        if (model.isEmpty()) model = "Android";
        return model.length() > 64 ? model.substring(0, 64) : model;
    }

    private static ThreadFactory daemonThread() {
        return runnable -> {
            Thread thread = new Thread(runnable, "neha-direct");
            thread.setDaemon(true);
            return thread;
        };
    }
}
