package ai.neha.android;

import android.content.Context;
import android.content.DialogInterface;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageInstaller;
import android.content.res.Configuration;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.system.ErrnoException;
import android.system.Os;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import androidx.appcompat.app.AlertDialog;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileNotFoundException;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.ref.WeakReference;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadFactory;
import java.util.concurrent.atomic.AtomicInteger;

/** Owns update checks, the verified APK cache, and Android's install session. */
final class AppUpdater {

    private static final String PREFS = "neha-updates";
    private static final String LAST_CHECK = "last_check_ms";
    private static final String DISMISSED = "dismissed_version_code";
    private static final String AVAILABLE_MANIFEST = "available_manifest";
    private static final String PENDING_INSTALL_SESSION = "pending_install_session";
    private static final String PENDING_INSTALL_VERSION = "pending_install_version";
    private static final String LAST_INSTALL_ATTEMPT = "last_install_attempt";
    private static final String RECEIVE_BETA = "receive_beta";
    private static final String TAG = "NehaUpdates";
    private static final int NETWORK_TIMEOUT_MS = 15000;
    private static final int MAX_MANIFEST_BYTES = 16 * 1024;
    private static final int MAX_FEED_BYTES = 256 * 1024;
    private static final int MAX_REDIRECTS = 5;
    private static final String RELEASE_BASE_URL =
        BuildConfig.RELEASE_BASE_URL.replaceAll("/+$", "");
    private static final String MANIFEST_URL =
        RELEASE_BASE_URL + "/latest/download/android-latest.json";
    private static final String BETA_POINTER_URL =
        RELEASE_BASE_URL + "/latest/beta.json";
    private static final String BETA_FEED_URL =
        RELEASE_BASE_URL + ".atom";

    private static WeakReference<AppUpdater> active = new WeakReference<>(null);
    private static final AtomicInteger NEXT_INSTALL_SESSION = new AtomicInteger();

    /** How the receiver should treat an install result it just delivered. */
    enum ReceiptDisposition {
        HANDLED,
        IGNORED,
        FALLBACK
    }

    private final MainActivity activity;
    private final SharedPreferences preferences;
    private final File cacheDirectory;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final ExecutorService io;
    private final UpdateCheckCallbacks checkCallbacks = new UpdateCheckCallbacks();
    private final View spaceShell;
    private final View bannerRow;
    private final View bannerDivider;
    private final TextView bannerText;
    private final Button bannerUpdate;
    private final Button bannerLater;
    private final Runnable automaticCheck = () -> check(false, null);

    private volatile UpdateState state = UpdateState.IDLE;
    private volatile UpdateManifest available;
    private volatile boolean cached;
    private volatile UpdateFailure failure;
    private boolean checkHasManualCaller;
    private volatile int progress;
    private volatile boolean downloadCancelled;
    private volatile HttpURLConnection downloadConnection;
    private volatile boolean destroyed;
    /** Monotonic generation invalidating in-flight checks across channel switches. */
    private final AtomicInteger checkGeneration = new AtomicInteger();
    /** The Beta preference changed since the last check read the feed. */
    private boolean channelChanged;
    private boolean spaceVisible;
    private final UpdateDialogLifecycle dialogLifecycle = new UpdateDialogLifecycle();
    private boolean awaitingPermissionResult;
    private volatile boolean foreground;
    private volatile boolean leftForegroundSinceConfirm;
    private volatile boolean sessionInFlight;
    private volatile int currentSessionId = -1;
    private volatile boolean awaitingSystemConfirm;
    private boolean installDialogDismissed;
    private volatile Runnable changeListener;
    private String deferredCleanupVersion;
    private AlertDialog dialog;
    private View dialogButtonPanel;
    private TextView dialogMessage;
    private ProgressBar dialogProgress;
    private Button dialogPositive;
    private Button dialogNegative;
    private Button dialogNeutral;
    AppUpdater(
        MainActivity activity,
        View spaceShell,
        View bannerRow,
        View bannerDivider,
        TextView bannerText,
        Button bannerUpdate,
        Button bannerLater
    ) {
        this.activity = activity;
        this.spaceShell = spaceShell;
        this.bannerRow = bannerRow;
        this.bannerDivider = bannerDivider;
        this.bannerText = bannerText;
        this.bannerUpdate = bannerUpdate;
        this.bannerLater = bannerLater;
        preferences = activity.getSharedPreferences(PREFS, 0);
        cacheDirectory = new File(activity.getCacheDir(), "updates");
        io = Executors.newSingleThreadExecutor(
            new ThreadFactory() {
                @Override
                public Thread newThread(Runnable runnable) {
                    Thread thread = new Thread(runnable, "neha-android-updater");
                    thread.setDaemon(true);
                    return thread;
                }
            }
        );
        active = new WeakReference<>(this);
        bannerUpdate.setOnClickListener(view -> startUpdate());
        bannerLater.setOnClickListener(view -> dismissAvailable());
        applyBannerTheme();
    }

    void start() {
        restoreCache();
        if (automaticUpdatesEnabled()) scheduleAutomaticCheck(UpdatePolicy.FIRST_CHECK_DELAY_MS);
    }

    void onResume() {
        foreground = true;
        if (UpdatePolicy.shouldContinueAfterResume(awaitingPermissionResult, hasInstallPermission())) {
            awaitingPermissionResult = false;
            continueInstall();
            return;
        }
        if (
            UpdatePolicy.shouldRecoverInstallAfterResume(
                awaitingSystemConfirm,
                leftForegroundSinceConfirm,
                sessionInFlight,
                state,
                cached
            )
        ) {
            // Android may have blocked the background confirmation activity, so
            // no terminal result will arrive; return to the Install action. An
            // explicit Close keeps its intent: the banner returns, no dialog.
            boolean reopenDialog = !installDialogDismissed;
            awaitingSystemConfirm = false;
            leftForegroundSinceConfirm = false;
            state = UpdateState.READY_TO_INSTALL;
            failure = null;
            if (reopenDialog) dialogLifecycle.request();
            changed();
            runDeferredCleanup();
        }
    }

    void onPause() {
        foreground = false;
        if (awaitingSystemConfirm) leftForegroundSinceConfirm = true;
    }

    void onConfigurationChanged() {
        applyBannerTheme();
        dismissDialog();
        changed();
    }

    void setSpaceVisible(boolean visible) {
        if (destroyed) return;
        spaceVisible = visible;
        spaceShell.setVisibility(visible ? View.VISIBLE : View.INVISIBLE);
        changed();
    }

    void destroy() {
        destroyed = true;
        awaitingPermissionResult = false;
        sessionInFlight = false;
        awaitingSystemConfirm = false;
        leftForegroundSinceConfirm = false;
        installDialogDismissed = false;
        currentSessionId = -1;
        main.removeCallbacks(automaticCheck);
        checkCallbacks.finishAll();
        downloadCancelled = true;
        disconnectInBackground(downloadConnection);
        io.shutdownNow();
        changeListener = null;
        dismissDialog();
        if (active.get() == this) active.clear();
    }

    void setChangeListener(Runnable listener) {
        changeListener = listener;
    }

    String currentVersion() {
        return BuildConfig.VERSION_NAME;
    }

    String channel() {
        return BuildConfig.UPDATE_CHANNEL;
    }

    /** Whether this build receives Beta previews, with the build's own default. */
    boolean receiveBeta() {
        Boolean stored = preferences.contains(RECEIVE_BETA)
            ? Boolean.valueOf(preferences.getBoolean(RECEIVE_BETA, false))
            : null;
        return UpdatePolicy.receiveBeta(stored, "beta".equals(BuildConfig.UPDATE_CHANNEL));
    }

    /**
     * Switches the persisted Beta preference. Turning Beta off never downgrades:
     * the next Stable release is offered when it is newer than the installed
     * version, and the dialog says so.
     */
    void setReceiveBeta(boolean enabled) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(() -> setReceiveBeta(enabled));
            return;
        }
        if (destroyed || isBusy() || receiveBeta() == enabled) return;
        preferences.edit().putBoolean(RECEIVE_BETA, enabled).apply();
        // Invalidate any in-flight check on the previous channel so its stale
        // result cannot overwrite the new channel's state or manifest cache.
        checkGeneration.incrementAndGet();
        boolean wasChecking = state == UpdateState.CHECKING;
        // The next silent check reads a different feed; do not let the
        // cooldown from the previous channel hide the new channel's release.
        channelChanged = true;
        clearAvailable();
        state = UpdateState.IDLE;
        progress = 0;
        failure = null;
        changed();
        if (wasChecking) finishCheckCallbacks();
        if (automaticUpdatesEnabled()) check(false, null);
    }

    String stateName() {
        return state.name().toLowerCase(Locale.ROOT);
    }

    String availableVersion() {
        UpdateManifest manifest = available;
        return manifest == null ? null : manifest.version();
    }

    int availableVersionCode() {
        UpdateManifest manifest = available;
        return manifest == null ? 0 : manifest.versionCode();
    }

    long availableSize() {
        UpdateManifest manifest = available;
        return manifest == null ? 0 : manifest.size();
    }

    boolean isCached() {
        return cached;
    }

    boolean isSupported() {
        return automaticUpdatesEnabled();
    }

    void check(boolean manual, Runnable callback) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(() -> check(manual, callback));
            return;
        }
        if (destroyed) {
            if (callback != null) callback.run();
            return;
        }
        if (!automaticUpdatesEnabled()) {
            state = UpdateState.ERROR;
            failure = UpdateFailure.UNSUPPORTED;
            dialogLifecycle.request();
            changed();
            activity.openExternal(Uri.parse(UpdateManifest.releasesPageUrl()));
            if (callback != null) callback.run();
            return;
        }
        if (state == UpdateState.CHECKING) {
            checkHasManualCaller = UpdatePolicy.mergeManualCaller(checkHasManualCaller, manual);
            if (manual) dialogLifecycle.request();
            changed();
            if (callback != null) checkCallbacks.add(callback);
            return;
        }
        if (isBusy()) {
            if (manual) {
                dialogLifecycle.request();
                changed();
            } else {
                scheduleAutomaticCheck(UpdatePolicy.BUSY_CHECK_RETRY_MS);
            }
            if (callback != null) callback.run();
            return;
        }

        long now = System.currentTimeMillis();
        long lastCheck = preferences.getLong(LAST_CHECK, 0);
        if (!UpdatePolicy.shouldRunSilentCheck(manual, channelChanged, now, lastCheck)) {
            scheduleAutomaticCheck(UpdatePolicy.nextAutomaticCheckDelayMs(false, now, lastCheck));
            if (callback != null) callback.run();
            return;
        }

        final int generation = checkGeneration.incrementAndGet();
        if (callback != null) checkCallbacks.add(callback);
        checkHasManualCaller = manual;
        channelChanged = false;
        preferences.edit().putLong(LAST_CHECK, now).apply();
        state = UpdateState.CHECKING;
        failure = null;
        progress = 0;
        if (manual) dialogLifecycle.request();
        changed();
        io.execute(
            () -> {
                if (destroyed || generation != checkGeneration.get()) return;
                try {
                    UpdateManifest manifest = fetchManifest();
                    if (manifest == null) {
                        onCheckWithoutUpdate(generation);
                    } else if (!manifest.isCompatibleWith(Build.VERSION.SDK_INT)) {
                        onCheckIncompatible(generation);
                    } else if (!manifest.isNewerThan(BuildConfig.VERSION_CODE, BuildConfig.VERSION_NAME)) {
                        onCheckWithoutUpdate(generation);
                    } else {
                        onCheckAvailable(generation, manifest);
                    }
                } catch (IOException | RuntimeException refused) {
                    onCheckFailure(generation);
                }
            }
        );
    }

    void startUpdate() {
        if (destroyed) return;
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(this::startUpdate);
            return;
        }
        if (!automaticUpdatesEnabled()) {
            check(true, null);
            return;
        }
        if (state == UpdateState.CHECKING || isBusy()) {
            dialogLifecycle.request();
            changed();
            return;
        }
        if (available == null) {
            check(true, null);
            return;
        }
        dialogLifecycle.request();
        if (cached) {
            continueInstall();
        } else {
            beginDownload();
        }
    }

    void openReleases() {
        if (destroyed) return;
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(this::openReleases);
            return;
        }
        UpdateManifest manifest = available;
        boolean list = manifest == null || failure == UpdateFailure.CONFLICT || failure == UpdateFailure.UNSUPPORTED;
        String url = list ? UpdateManifest.releasesPageUrl() : UpdateManifest.releasePageUrl(manifest.version());
        activity.openExternal(Uri.parse(url));
    }

    private boolean automaticUpdatesEnabled() {
        int flags = activity.getApplicationInfo().flags;
        boolean debuggable = (flags & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        return UpdatePolicy.supportsAutomaticUpdates(debuggable, BuildConfig.UPDATE_CHANNEL);
    }

    private boolean isBusy() {
        return state == UpdateState.DOWNLOADING
            || state == UpdateState.VERIFYING
            || state == UpdateState.PERMISSION_REQUIRED
            || state == UpdateState.INSTALLING;
    }

    private void scheduleAutomaticCheck(long delayMs) {
        main.removeCallbacks(automaticCheck);
        if (automaticUpdatesEnabled() && !destroyed) main.postDelayed(automaticCheck, delayMs);
    }

    private void rescheduleAutomaticCheck() {
        long now = System.currentTimeMillis();
        scheduleAutomaticCheck(
            UpdatePolicy.nextAutomaticCheckDelayMs(false, now, preferences.getLong(LAST_CHECK, 0))
        );
    }

    private void finishCheckCallbacks() {
        checkHasManualCaller = false;
        checkCallbacks.finishAll();
    }

    private void clearAvailable() {
        available = null;
        cached = false;
        InstallSessionRecord.clearManifest(manifestStore(preferences));
        pruneInBackground(null);
    }

    private void onCheckWithoutUpdate(int generation) {
        main.post(
            () -> {
                if (destroyed || generation != checkGeneration.get()) return;
                boolean manual = checkHasManualCaller;
                if (UpdatePolicy.shouldWithdrawAvailable(true, false)) clearAvailable();
                state = manual ? UpdateState.UP_TO_DATE : UpdateState.IDLE;
                failure = null;
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private void onCheckIncompatible(int generation) {
        main.post(
            () -> {
                if (destroyed || generation != checkGeneration.get()) return;
                boolean manual = checkHasManualCaller;
                if (UpdatePolicy.shouldWithdrawAvailable(true, false)) clearAvailable();
                if (manual) {
                    state = UpdateState.ERROR;
                    failure = UpdateFailure.INCOMPATIBLE;
                    dialogLifecycle.request();
                } else {
                    state = UpdateState.IDLE;
                }
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private void onCheckFailure(int generation) {
        main.post(
            () -> {
                if (destroyed || generation != checkGeneration.get()) return;
                boolean manual = checkHasManualCaller;
                failure = UpdateFailure.CHECK;
                if (UpdatePolicy.shouldWithdrawAvailable(false, false)) clearAvailable();
                if (manual) {
                    state = UpdateState.ERROR;
                    dialogLifecycle.request();
                } else if (available == null) {
                    state = UpdateState.IDLE;
                } else {
                    state = cached ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
                }
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private void onCheckAvailable(int generation, UpdateManifest manifest) {
        if (destroyed || generation != checkGeneration.get()) return;
        String keep = UpdatePolicy.apkName(manifest.version());
        UpdatePolicy.prune(cacheDirectory, keep);
        boolean validCache = cacheMatches(manifest);
        if (!validCache) new File(cacheDirectory, keep).delete();
        main.post(
            () -> {
                if (destroyed || generation != checkGeneration.get()) return;
                InstallSessionRecord.writeManifest(manifestStore(preferences), manifest.toJson());
                available = manifest;
                cached = validCache;
                state = validCache ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
                failure = null;
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private UpdateManifest fetchManifest() throws IOException {
        if (receiveBeta()) {
            String newest = fetchBetaVersion();
            if (newest != null) {
                UpdateManifest beta = fetchManifestAt(
                    RELEASE_BASE_URL + "/download/v" + newest + "/android-latest.json"
                );
                if (beta != null && newest.equals(beta.version())) return beta;
            }
        }
        // Before the first Stable release this read is a 404, which is not a
        // failure: the shell has no update yet.
        return fetchManifestAt(MANIFEST_URL);
    }

    /**
     * The greatest published release named by the releases feed or CDN beta pointer.
     *
     * <p>Tries the GitHub releases atom feed first; when absent (such as on a
     * static CDN mirror), reads {@code latest/beta.json}.
     */
    private String fetchBetaVersion() throws IOException {
        String feed = fetchText(BETA_FEED_URL, MAX_FEED_BYTES);
        if (feed != null) {
            return UpdateManifest.newestVersion(feed);
        }
        String pointer = fetchText(BETA_POINTER_URL, MAX_MANIFEST_BYTES);
        return UpdateManifest.parseChannelPointerVersion(pointer);
    }

    private UpdateManifest fetchManifestAt(String address) throws IOException {
        String body = fetchText(address, MAX_MANIFEST_BYTES);
        return body == null ? null : UpdateManifest.parse(body);
    }

    private String fetchText(String address, int limit) throws IOException {
        HttpURLConnection connection = openConnection(address, false, true);
        if (connection == null) return null;
        try {
            ByteArrayOutputStream output = new ByteArrayOutputStream();
            try (InputStream input = connection.getInputStream()) {
                byte[] buffer = new byte[8192];
                int count;
                while ((count = input.read(buffer)) != -1) {
                    if (output.size() + count > limit) throw new IOException("Update response too large");
                    output.write(buffer, 0, count);
                }
            }
            return new String(output.toByteArray(), StandardCharsets.UTF_8);
        } finally {
            connection.disconnect();
        }
    }

    private HttpURLConnection openConnection(String address, boolean cancellable) throws IOException {
        return openConnection(address, cancellable, false);
    }

    private HttpURLConnection openConnection(String address, boolean cancellable, boolean allowNotFound)
        throws IOException {
        URL current = new URL(address);
        for (int redirects = 0; redirects <= MAX_REDIRECTS; redirects++) {
            if (cancellable && downloadCancelled) throw new DownloadCancelled();
            if (!"https".equalsIgnoreCase(current.getProtocol()) || current.getUserInfo() != null) {
                throw new IOException("Unsafe update URL");
            }
            HttpURLConnection connection = (HttpURLConnection) current.openConnection();
            // Register before the request so a cancellation can disconnect it,
            // including while a redirect is still being followed.
            if (cancellable) downloadConnection = connection;
            try {
                // A cancel between the flag check above and this publication would
                // otherwise leave getResponseCode() waiting for the read timeout.
                if (cancellable && downloadCancelled) throw cancelConnection(connection);
                connection.setConnectTimeout(NETWORK_TIMEOUT_MS);
                connection.setReadTimeout(NETWORK_TIMEOUT_MS);
                connection.setInstanceFollowRedirects(false);
                connection.setRequestProperty("Accept", "application/json, application/octet-stream");
                connection.setRequestProperty("Accept-Encoding", "identity");
                connection.setRequestProperty("User-Agent", "Neha-Android/" + BuildConfig.VERSION_NAME);
                int status = connection.getResponseCode();
                if (status == HttpURLConnection.HTTP_MOVED_PERM
                    || status == HttpURLConnection.HTTP_MOVED_TEMP
                    || status == HttpURLConnection.HTTP_SEE_OTHER
                    || status == 307
                    || status == 308) {
                    String location = connection.getHeaderField("Location");
                    disconnectConnection(connection);
                    if (location == null) throw new IOException("Missing redirect");
                    current = new URL(current, location);
                    continue;
                }
                if (status != HttpURLConnection.HTTP_OK) {
                    disconnectConnection(connection);
                    if (allowNotFound && status == HttpURLConnection.HTTP_NOT_FOUND) return null;
                    throw new IOException("Update HTTP " + status);
                }
                if (cancellable && downloadCancelled) throw cancelConnection(connection);
                return connection;
            } catch (IOException | RuntimeException refused) {
                disconnectConnection(connection);
                throw refused;
            }
        }
        throw new IOException("Too many update redirects");
    }

    private DownloadCancelled cancelConnection(HttpURLConnection connection) {
        disconnectConnection(connection);
        return new DownloadCancelled();
    }

    private void disconnectConnection(HttpURLConnection connection) {
        try {
            connection.disconnect();
        } catch (RuntimeException ignored) {
            // The download thread may already have closed it.
        }
        if (downloadConnection == connection) downloadConnection = null;
    }

    private void restoreCache() {
        final int generation = checkGeneration.get();
        boolean supported = automaticUpdatesEnabled();
        io.execute(
            () -> {
                UpdatePolicy.ensureDirectory(cacheDirectory);
                UpdatePolicy.clean(cacheDirectory, BuildConfig.VERSION_CODE);
                UpdateManifest manifest = null;
                String saved = InstallSessionRecord.readManifest(manifestStore(preferences));
                if (saved != null) {
                    UpdateManifest parsed = null;
                    try {
                        parsed = UpdateManifest.parse(saved);
                    } catch (IllegalArgumentException invalid) {
                        parsed = null;
                    }
                    boolean usable = parsed != null
                        && parsed.isNewerThan(BuildConfig.VERSION_CODE, BuildConfig.VERSION_NAME)
                        && parsed.isCompatibleWith(Build.VERSION.SDK_INT)
                        && (!UpdateManifest.isPrerelease(parsed.version()) || receiveBeta());
                    if (UpdatePolicy.shouldRestoreAvailable(supported, usable)) {
                        manifest = parsed;
                    } else {
                        InstallSessionRecord.clearManifest(manifestStore(preferences));
                    }
                }
                boolean validCache = manifest != null && cacheMatches(manifest);
                if (manifest != null && !validCache) new File(cacheDirectory, UpdatePolicy.apkName(manifest.version())).delete();
                UpdateManifest restored = manifest;
                boolean restoredCache = validCache;
                main.post(
                    () -> {
                        if (destroyed || generation != checkGeneration.get()) return;
                        if (restored != null) {
                            available = restored;
                            cached = restoredCache;
                            if (state == UpdateState.IDLE) state = restoredCache ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
                        }
                        changed();
                    }
                );
            }
        );
    }

    private void dismissAvailable() {
        UpdateManifest manifest = available;
        if (manifest == null) return;
        preferences.edit().putInt(DISMISSED, manifest.versionCode()).apply();
        changed();
    }

    private void beginDownload() {
        UpdateManifest manifest = available;
        if (manifest == null) return;
        state = UpdateState.DOWNLOADING;
        failure = null;
        progress = 0;
        downloadCancelled = false;
        dialogLifecycle.request();
        changed();
        io.execute(() -> download(manifest));
    }

    private void download(UpdateManifest manifest) {
        File part = new File(cacheDirectory, UpdatePolicy.partName(manifest.version()));
        File apk = new File(cacheDirectory, UpdatePolicy.apkName(manifest.version()));
        HttpURLConnection connection = null;
        try {
            connection = openConnection(manifest.apkUrl(RELEASE_BASE_URL), true);
            downloadConnection = connection;
            long declared = connection.getContentLengthLong();
            if (declared >= 0 && declared != manifest.size()) throw new VerificationFailed();
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            long total = 0;
            // Android may have reclaimed the cache directory since the cold start.
            if (!UpdatePolicy.ensureDirectory(cacheDirectory)) throw new StorageUnavailable();
            try (InputStream input = connection.getInputStream(); FileOutputStream output = new FileOutputStream(part)) {
                byte[] buffer = new byte[32 * 1024];
                int count;
                while ((count = input.read(buffer)) != -1) {
                    if (downloadCancelled) throw new DownloadCancelled();
                    total += count;
                    if (total > manifest.size() || total > UpdateManifest.MAX_APK_BYTES) throw new VerificationFailed();
                    output.write(buffer, 0, count);
                    digest.update(buffer, 0, count);
                    publishProgress(manifest, total);
                }
                output.flush();
                output.getFD().sync();
            }
            if (downloadCancelled) throw new DownloadCancelled();
            if (total != manifest.size() || !hex(digest.digest()).equals(manifest.sha256())) {
                throw new VerificationFailed();
            }
            try {
                Os.rename(part.getAbsolutePath(), apk.getAbsolutePath());
            } catch (ErrnoException refused) {
                throw new IOException("Could not finish update download", refused);
            }
            main.post(
                () -> {
                    if (destroyed) return;
                    UpdatePolicy.DownloadOutcome outcome = UpdatePolicy.afterDownload(downloadCancelled, true);
                    cached = outcome.cached;
                    progress = 100;
                    state = outcome.state;
                    failure = null;
                    changed();
                    if (outcome.state == UpdateState.VERIFYING) main.post(this::continueInstall);
                }
            );
        } catch (DownloadCancelled cancelled) {
            part.delete();
            main.post(
                () -> {
                    if (destroyed) return;
                    UpdatePolicy.DownloadOutcome outcome = UpdatePolicy.afterDownload(true, false);
                    cached = outcome.cached;
                    state = outcome.state;
                    failure = null;
                    progress = 0;
                    changed();
                }
            );
        } catch (VerificationFailed invalid) {
            part.delete();
            apk.delete();
            main.post(() -> downloadFailed(UpdateFailure.VERIFY));
        } catch (StorageUnavailable unavailable) {
            part.delete();
            main.post(() -> downloadFailed(UpdateFailure.STORAGE));
        } catch (IOException | RuntimeException | NoSuchAlgorithmException refused) {
            part.delete();
            if (downloadCancelled) {
                main.post(
                    () -> {
                        if (destroyed) return;
                        UpdatePolicy.DownloadOutcome outcome = UpdatePolicy.afterDownload(true, false);
                        cached = outcome.cached;
                        state = outcome.state;
                        failure = null;
                        progress = 0;
                        changed();
                    }
                );
            } else {
                main.post(() -> downloadFailed(UpdateFailure.DOWNLOAD));
            }
        } finally {
            if (downloadConnection == connection) downloadConnection = null;
            if (connection != null) connection.disconnect();
        }
    }

    private void publishProgress(UpdateManifest manifest, long downloaded) {
        int percent = (int) Math.min(100L, downloaded * 100L / manifest.size());
        if (percent == progress) return;
        progress = percent;
        main.post(
            () -> {
                if (!destroyed && state == UpdateState.DOWNLOADING) changed();
            }
        );
    }

    private void downloadFailed(UpdateFailure reason) {
        if (destroyed) return;
        cached = false;
        state = UpdateState.ERROR;
        failure = reason;
        progress = 0;
        changed();
    }

    private void cancelDownload() {
        if (state != UpdateState.DOWNLOADING) return;
        boolean firstCancel = !downloadCancelled;
        downloadCancelled = true;
        // disconnect() can wait on the downloading thread's connection lock, so it
        // never runs on the UI thread. The single-threaded io executor cannot
        // preempt its own blocked download, so a disposable daemon thread does it.
        if (firstCancel) disconnectInBackground(downloadConnection);
        dialogLifecycle.close();
        dismissDialog();
        renderBanner();
    }

    private void disconnectInBackground(HttpURLConnection connection) {
        if (connection == null) return;
        Thread thread = new Thread(
            () -> {
                try {
                    connection.disconnect();
                } catch (RuntimeException ignored) {
                    // The download thread may already have closed it.
                }
            },
            "neha-update-disconnect"
        );
        thread.setDaemon(true);
        thread.start();
    }

    private void pruneInBackground(String keepApkName) {
        try {
            io.execute(() -> UpdatePolicy.prune(cacheDirectory, keepApkName));
        } catch (RejectedExecutionException stopped) {
            // The updater is shutting down; Android reclaims this cache with the app.
        }
    }

    private boolean hasInstallPermission() {
        return Build.VERSION.SDK_INT < Build.VERSION_CODES.O
            || activity.getPackageManager().canRequestPackageInstalls();
    }

    private void continueInstall() {
        UpdateManifest manifest = available;
        if (manifest == null || !cached || destroyed) return;
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(this::continueInstall);
            return;
        }
        if (!hasInstallPermission()) {
            awaitingPermissionResult = false;
            failure = null;
            state = UpdateState.PERMISSION_REQUIRED;
            dialogLifecycle.request();
            changed();
            return;
        }
        state = UpdateState.INSTALLING;
        sessionInFlight = true;
        currentSessionId = -1;
        awaitingSystemConfirm = false;
        leftForegroundSinceConfirm = false;
        installDialogDismissed = UpdatePolicy.installDialogDismissed(
            installDialogDismissed,
            UpdatePolicy.InstallDialogEvent.NEW_ATTEMPT
        );
        failure = null;
        dialogLifecycle.request();
        changed();
        io.execute(() -> writeSessionAndCommit(manifest));
    }

    private void writeSessionAndCommit(UpdateManifest manifest) {
        final int attemptId;
        try {
            attemptId = InstallSessionRecord.allocate(
                installRecordStore(preferences),
                highWaterStore(preferences),
                NEXT_INSTALL_SESSION
            );
        } catch (RuntimeException refused) {
            Log.w(TAG, "Could not persist the install attempt id", refused);
            main.post(() -> installFailed(UpdateFailure.INSTALL, -1));
            return;
        }
        if (attemptId < 0) {
            Log.w(TAG, "Could not persist the install attempt id; abandoning before session creation");
            main.post(() -> installFailed(UpdateFailure.INSTALL, -1));
            return;
        }
        currentSessionId = attemptId;
        PackageInstaller installer = null;
        int sessionId = -1;
        PackageInstaller.Session session = null;
        boolean committed = false;
        try {
            installer = activity.getPackageManager().getPackageInstaller();
            PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
            params.setAppPackageName(activity.getPackageName());
            params.setSize(manifest.size());
            if (Build.VERSION.SDK_INT >= 34) params.setRequestUpdateOwnership(true);
            sessionId = installer.createSession(params);
            session = installer.openSession(sessionId);
            File apk = new File(cacheDirectory, UpdatePolicy.apkName(manifest.version()));
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            long total = 0;
            try (OutputStream output = session.openWrite("neha.apk", 0, manifest.size())) {
                try (InputStream input = new FileInputStream(apk)) {
                    byte[] buffer = new byte[32 * 1024];
                    int count;
                    while ((count = input.read(buffer)) != -1) {
                        total += count;
                        if (total > manifest.size() || total > UpdateManifest.MAX_APK_BYTES) throw new VerificationFailed();
                        output.write(buffer, 0, count);
                        digest.update(buffer, 0, count);
                    }
                }
                if (total != manifest.size() || !hex(digest.digest()).equals(manifest.sha256())) {
                    throw new VerificationFailed();
                }
                output.flush();
                session.fsync(output);
            }
            Intent intent = new Intent(activity, UpdateInstallReceiver.class).setPackage(activity.getPackageName());
            intent.putExtra(UpdateInstallReceiver.EXTRA_SESSION_ID, attemptId);
            // The system fills the receiver intent on Android 12 and later, so it
            // must be mutable there; older releases have no mutability flag.
            int resultFlags = android.app.PendingIntent.FLAG_UPDATE_CURRENT;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                resultFlags |= android.app.PendingIntent.FLAG_MUTABLE;
            }
            android.app.PendingIntent result = android.app.PendingIntent.getBroadcast(
                activity,
                sessionId,
                intent,
                resultFlags
            );
            if (
                destroyed
                    || state != UpdateState.INSTALLING
                    || !UpdatePolicy.isCurrentInstallResult(attemptId, currentSessionId)
            ) {
                throw new InstallAbandoned();
            }
            // The committed session must stay recognizable after this Activity is
            // replaced, so record it before the system can deliver a result. A
            // record that cannot be written refuses the install instead.
            if (!persistPendingInstall(manifest.version(), attemptId)) {
                Log.w(TAG, "Could not persist the install session; abandoning before commit");
                throw new InstallRecordUnavailable();
            }
            session.commit(result.getIntentSender());
            committed = true;
            // The write and commit are done; the pending confirmation owns the
            // install from here, so a Resume may recover a blocked prompt.
            sessionInFlight = false;
        } catch (VerificationFailed invalid) {
            clearPendingInstallFor(attemptId);
            new File(cacheDirectory, UpdatePolicy.apkName(manifest.version())).delete();
            main.post(() -> installFailed(UpdateFailure.VERIFY, attemptId));
        } catch (InstallAbandoned abandoned) {
            clearPendingInstallFor(attemptId);
            main.post(() -> abortInstallWrite(attemptId));
        } catch (InstallRecordUnavailable unavailable) {
            clearPendingInstallFor(attemptId);
            main.post(() -> installFailed(UpdateFailure.INSTALL, attemptId));
        } catch (FileNotFoundException missing) {
            clearPendingInstallFor(attemptId);
            main.post(
                () -> {
                    if (destroyed) return;
                    sessionInFlight = false;
                    currentSessionId = -1;
                    awaitingSystemConfirm = false;
                    leftForegroundSinceConfirm = false;
                    installDialogDismissed = UpdatePolicy.installDialogDismissed(
                        installDialogDismissed,
                        UpdatePolicy.InstallDialogEvent.TERMINAL_RESULT
                    );
                    cached = false;
                    state = UpdateState.AVAILABLE;
                    failure = null;
                    changed();
                    runDeferredCleanup();
                }
            );
        } catch (IOException | RuntimeException | NoSuchAlgorithmException refused) {
            clearPendingInstallFor(attemptId);
            main.post(() -> installFailed(UpdateFailure.INSTALL, attemptId));
        } finally {
            if (session != null) {
                if (!committed) {
                    try {
                        session.abandon();
                    } catch (RuntimeException ignored) {
                        // The session may already have been closed by Android.
                    }
                }
                try {
                    session.close();
                } catch (RuntimeException ignored) {
                    // The install result, not close(), is authoritative.
                }
            } else if (!committed && sessionId >= 0 && installer != null) {
                try {
                    installer.abandonSession(sessionId);
                } catch (RuntimeException ignored) {
                    // Android may already have discarded the unopened session.
                }
            }
        }
    }

    private void installFailed(UpdateFailure reason, int attemptId) {
        if (destroyed) return;
        if (reason == UpdateFailure.VERIFY) cached = false;
        sessionInFlight = false;
        currentSessionId = -1;
        awaitingSystemConfirm = false;
        leftForegroundSinceConfirm = false;
        installDialogDismissed = UpdatePolicy.installDialogDismissed(
            installDialogDismissed,
            UpdatePolicy.InstallDialogEvent.TERMINAL_RESULT
        );
        clearPendingInstallFor(attemptId);
        state = UpdateState.ERROR;
        failure = reason;
        changed();
        runDeferredCleanup();
    }

    /** Abandons a session whose write or commit no longer belongs to the current attempt. */
    private void abortInstallWrite(int attemptId) {
        sessionInFlight = false;
        currentSessionId = -1;
        clearPendingInstallFor(attemptId);
        if (destroyed) return;
        if (state == UpdateState.INSTALLING) {
            awaitingSystemConfirm = false;
            leftForegroundSinceConfirm = false;
            failure = null;
            state = cached ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
            changed();
            runDeferredCleanup();
        }
    }

    private void openInstallSettings() {
        try {
            activity.startActivity(
                new Intent(
                    Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:" + activity.getPackageName())
                )
            );
            awaitingPermissionResult = true;
        } catch (RuntimeException refused) {
            awaitingPermissionResult = false;
            state = UpdateState.ERROR;
            failure = UpdateFailure.PERMISSION;
            changed();
        }
    }

    private void cancelPermissionPrompt() {
        awaitingPermissionResult = false;
        state = cached ? UpdateState.READY_TO_INSTALL : UpdateState.AVAILABLE;
        dialogLifecycle.close();
        changed();
    }

    private boolean persistPendingInstall(String version, int attemptId) {
        return InstallSessionRecord.persist(installRecordStore(preferences), attemptId, version);
    }

    private void clearPendingInstallFor(int attemptId) {
        InstallSessionRecord.clearIfMatches(installRecordStore(preferences), attemptId);
    }

    private static SharedPreferences installPreferences(Context context) {
        Context application = context.getApplicationContext();
        return (application == null ? context : application).getSharedPreferences(PREFS, 0);
    }

    private static InstallSessionRecord.Store installRecordStore(SharedPreferences preferences) {
        return new InstallSessionRecord.Store() {
            @Override
            public InstallSessionRecord.Record read() {
                int sessionId = preferences.getInt(PENDING_INSTALL_SESSION, -1);
                if (sessionId < 0) return null;
                return new InstallSessionRecord.Record(sessionId, preferences.getString(PENDING_INSTALL_VERSION, null));
            }

            @Override
            public boolean write(InstallSessionRecord.Record record) {
                return preferences
                    .edit()
                    .putInt(PENDING_INSTALL_SESSION, record.sessionId)
                    .putString(PENDING_INSTALL_VERSION, record.version)
                    .commit();
            }

            @Override
            public void clear() {
                preferences.edit().remove(PENDING_INSTALL_SESSION).remove(PENDING_INSTALL_VERSION).apply();
            }
        };
    }

    private static InstallSessionRecord.HighWaterStore highWaterStore(SharedPreferences preferences) {
        return new InstallSessionRecord.HighWaterStore() {
            @Override
            public int read() {
                return preferences.getInt(LAST_INSTALL_ATTEMPT, 0);
            }

            @Override
            public boolean write(int value) {
                return preferences.edit().putInt(LAST_INSTALL_ATTEMPT, value).commit();
            }
        };
    }

    private static InstallSessionRecord.ManifestStore manifestStore(SharedPreferences preferences) {
        return new InstallSessionRecord.ManifestStore() {
            @Override
            public String read() {
                return preferences.getString(AVAILABLE_MANIFEST, null);
            }

            @Override
            public void write(String value) {
                preferences.edit().putString(AVAILABLE_MANIFEST, value).apply();
            }

            @Override
            public void clear() {
                preferences.edit().remove(AVAILABLE_MANIFEST).apply();
            }
        };
    }

    static int committedInstallSession(Context context) {
        InstallSessionRecord.Record record = InstallSessionRecord.read(
            installRecordStore(installPreferences(context))
        );
        return record == null ? -1 : record.sessionId;
    }

    /**
     * Clears the persisted committed session when it still belongs to this receipt.
     * Returns that session's manifest version so only its own cache can be removed.
     */
    static String clearCommittedInstallIfMatches(Context context, int sessionId) {
        return InstallSessionRecord.clearIfMatches(
            installRecordStore(installPreferences(context)),
            sessionId
        );
    }

    /**
     * Routes a result by its install session: the live attempt, the committed
     * session that outlived its Activity, or an older one to ignore. The receiver
     * completes a result the live updater cannot own.
     */
    static ReceiptDisposition deliverInstallResult(Context context, int sessionId, int status, Intent confirmation) {
        AppUpdater updater = active.get();
        if (updater != null && updater.destroyed) updater = null;
        int liveSession = updater == null ? -1 : updater.currentSessionId;
        boolean liveAttempting = updater != null && updater.sessionInFlight;
        UpdatePolicy.InstallReceiptRoute route = UpdatePolicy.routeInstallReceipt(
            sessionId,
            liveSession,
            liveAttempting,
            committedInstallSession(context)
        );
        if (route == UpdatePolicy.InstallReceiptRoute.IGNORED) return ReceiptDisposition.IGNORED;
        if (route == UpdatePolicy.InstallReceiptRoute.CURRENT) {
            if (updater == null) return ReceiptDisposition.IGNORED;
            updater.onInstallResult(sessionId, status, confirmation);
            return ReceiptDisposition.HANDLED;
        }
        if (route == UpdatePolicy.InstallReceiptRoute.STALE_COMMITTED) {
            if (updater == null) return ReceiptDisposition.IGNORED;
            updater.onStaleCommittedResult(sessionId, status);
            return ReceiptDisposition.HANDLED;
        }
        // A committed session outlived its Activity: the receiver completes the
        // result itself and then updates any live instance that still exists.
        return ReceiptDisposition.FALLBACK;
    }

    /**
     * Applies a committed-session terminal result to the live instance when one
     * exists. Returns false when no live instance can own the update.
     */
    static boolean finishCommittedReceipt(Context context, int sessionId, int status) {
        AppUpdater updater = active.get();
        if (updater != null && !updater.destroyed) {
            updater.main.post(() -> updater.applyCommittedReceipt(sessionId, status));
            return true;
        }
        return false;
    }

    private void onInstallResult(int sessionId, int status, Intent confirmation) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(() -> onInstallResult(sessionId, status, confirmation));
            return;
        }
        if (destroyed) return;
        if (!UpdatePolicy.isCurrentInstallResult(sessionId, currentSessionId)) {
            // A receipt from an older session must not overwrite this attempt.
            return;
        }
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            // The commit behind this receipt is already done.
            sessionInFlight = false;
            // An explicit Close suppresses our dialog, not the system prompt.
            installDialogDismissed = UpdatePolicy.installDialogDismissed(
                installDialogDismissed,
                UpdatePolicy.InstallDialogEvent.SYSTEM_PROMPT
            );
            if (confirmation == null) {
                awaitingSystemConfirm = false;
                leftForegroundSinceConfirm = false;
                currentSessionId = -1;
                clearCommittedInstallIfMatches(activity.getApplicationContext(), sessionId);
                state = UpdateState.ERROR;
                failure = UpdateFailure.INSTALL;
                changed();
                return;
            }
            try {
                confirmation.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                activity.startActivity(confirmation);
                awaitingSystemConfirm = true;
                leftForegroundSinceConfirm = !foreground;
            } catch (RuntimeException refused) {
                awaitingSystemConfirm = false;
                leftForegroundSinceConfirm = false;
                currentSessionId = -1;
                clearCommittedInstallIfMatches(activity.getApplicationContext(), sessionId);
                state = UpdateState.ERROR;
                failure = UpdateFailure.INSTALL;
                changed();
            }
            return;
        }
        // A terminal result closes this session; later receipts for it are stale.
        sessionInFlight = false;
        awaitingSystemConfirm = false;
        leftForegroundSinceConfirm = false;
        currentSessionId = -1;
        clearCommittedInstallIfMatches(activity.getApplicationContext(), sessionId);
        installDialogDismissed = UpdatePolicy.installDialogDismissed(
            installDialogDismissed,
            UpdatePolicy.InstallDialogEvent.TERMINAL_RESULT
        );
        runDeferredCleanup();
        if (status == PackageInstaller.STATUS_SUCCESS) {
            available = null;
            cached = false;
            state = UpdateState.IDLE;
            failure = null;
            dialogLifecycle.close();
            InstallSessionRecord.clearManifest(manifestStore(preferences));
            pruneInBackground(null);
            changed();
            return;
        }
        if (status == PackageInstaller.STATUS_FAILURE_ABORTED) {
            state = UpdateState.READY_TO_INSTALL;
            failure = null;
            changed();
            return;
        }
        if (status == PackageInstaller.STATUS_FAILURE_CONFLICT) {
            cached = false;
            available = null;
            state = UpdateState.ERROR;
            failure = UpdateFailure.CONFLICT;
            InstallSessionRecord.clearManifest(manifestStore(preferences));
            pruneInBackground(null);
            changed();
            return;
        }
        state = UpdateState.ERROR;
        failure = status == PackageInstaller.STATUS_FAILURE_STORAGE ? UpdateFailure.STORAGE : UpdateFailure.INSTALL;
        changed();
    }

    /**
     * Applies a terminal result for a committed session that a previous Activity
     * created. Only that receipt's own persisted state and cache are touched; a
     * newer live attempt is never changed.
     */
    private void applyCommittedReceipt(int sessionId, int status) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(() -> applyCommittedReceipt(sessionId, status));
            return;
        }
        if (destroyed) return;
        UpdatePolicy.CommittedReceiptAction action = UpdatePolicy.committedReceiptAction(
            false,
            status == PackageInstaller.STATUS_FAILURE_ABORTED
        );
        String receiptVersion = clearCommittedInstallIfMatches(activity.getApplicationContext(), sessionId);
        boolean owns = UpdatePolicy.committedReceiptOwnsLive(sessionId, currentSessionId, sessionInFlight)
            && !isBusy()
            && liveVersionMatchesReceipt(receiptVersion);
        if (
            action == UpdatePolicy.CommittedReceiptAction.END_SESSION
                && (status == PackageInstaller.STATUS_SUCCESS || status == PackageInstaller.STATUS_FAILURE_CONFLICT)
        ) {
            if (
                UpdatePolicy.shouldDeferCommittedCacheCleanup(
                    sessionId,
                    currentSessionId,
                    sessionInFlight,
                    isBusy()
                )
            ) {
                deferCommittedCacheCleanup(receiptVersion);
            } else {
                removeReceiptCache(receiptVersion);
            }
        }
        if (!owns) return;
        installDialogDismissed = UpdatePolicy.installDialogDismissed(
            installDialogDismissed,
            UpdatePolicy.InstallDialogEvent.TERMINAL_RESULT
        );
        if (action == UpdatePolicy.CommittedReceiptAction.KEEP_VERIFIED_APK) {
            UpdateManifest manifest = available;
            if (manifest == null) return;
            // The hash of a 128 MiB APK belongs on the io thread; the main thread
            // only publishes the resulting state.
            io.execute(
                () -> {
                    boolean valid = cacheMatches(manifest);
                    main.post(
                        () -> {
                            if (destroyed || available != manifest) return;
                            UpdateState next = UpdatePolicy.afterCommittedAbort(
                                sessionId,
                                currentSessionId,
                                sessionInFlight,
                                valid
                            );
                            if (next == null) return;
                            cached = valid;
                            state = next;
                            failure = null;
                            changed();
                        }
                    );
                }
            );
            return;
        }
        if (status == PackageInstaller.STATUS_SUCCESS) {
            available = null;
            cached = false;
            state = UpdateState.IDLE;
            failure = null;
            dialogLifecycle.close();
            removeManifestIfReceiptVersion(receiptVersion);
            changed();
            return;
        }
        if (status == PackageInstaller.STATUS_FAILURE_CONFLICT) {
            cached = false;
            available = null;
            state = UpdateState.ERROR;
            failure = UpdateFailure.CONFLICT;
            removeManifestIfReceiptVersion(receiptVersion);
            changed();
            return;
        }
        state = UpdateState.ERROR;
        failure = status == PackageInstaller.STATUS_FAILURE_STORAGE ? UpdateFailure.STORAGE : UpdateFailure.INSTALL;
        changed();
    }

    /**
     * Handles a result for an older committed session while a newer attempt is live.
     * It may clean its own persisted record and cache, but never the new attempt.
     */
    private void onStaleCommittedResult(int sessionId, int status) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(() -> onStaleCommittedResult(sessionId, status));
            return;
        }
        if (destroyed) return;
        UpdatePolicy.CommittedReceiptAction action = UpdatePolicy.committedReceiptAction(
            status == PackageInstaller.STATUS_PENDING_USER_ACTION,
            status == PackageInstaller.STATUS_FAILURE_ABORTED
        );
        if (action == UpdatePolicy.CommittedReceiptAction.START_CONFIRMATION) {
            // A newer attempt owns the install; the old prompt must not reopen.
            return;
        }
        String receiptVersion = clearCommittedInstallIfMatches(activity.getApplicationContext(), sessionId);
        if (
            action == UpdatePolicy.CommittedReceiptAction.END_SESSION
                && (status == PackageInstaller.STATUS_SUCCESS || status == PackageInstaller.STATUS_FAILURE_CONFLICT)
        ) {
            if (
                UpdatePolicy.shouldDeferCommittedCacheCleanup(
                    sessionId,
                    currentSessionId,
                    sessionInFlight,
                    isBusy()
                )
            ) {
                deferCommittedCacheCleanup(receiptVersion);
            } else {
                removeReceiptCache(receiptVersion);
            }
        }
    }

    private void deferCommittedCacheCleanup(String version) {
        if (version != null) deferredCleanupVersion = version;
    }

    /** Runs only after a live attempt ends, so no new `.part` or target is in use. */
    private void runDeferredCleanup() {
        String version = deferredCleanupVersion;
        if (version == null) return;
        deferredCleanupVersion = null;
        String liveVersion = available == null ? null : available.version();
        if (version.equals(liveVersion)) return;
        removeReceiptCache(version);
    }

    private void removeReceiptCache(String version) {
        if (version == null) return;
        try {
            io.execute(() -> UpdatePolicy.pruneReceipt(cacheDirectory, version));
        } catch (RejectedExecutionException stopped) {
            // The updater is shutting down; Android reclaims this cache with the app.
        }
    }

    /** Version cleanup for a receipt whose Activity is gone; other versions stay. */
    static void clearReceiptCache(Context context, String version) {
        if (version == null) return;
        UpdatePolicy.pruneReceipt(new File(context.getCacheDir(), "updates"), version);
        SharedPreferences preferences = installPreferences(context);
        InstallSessionRecord.clearManifestIfVersion(manifestStore(preferences), version);
    }

    private boolean liveVersionMatchesReceipt(String receiptVersion) {
        if (receiptVersion == null) {
            return available == null && InstallSessionRecord.readManifest(manifestStore(preferences)) == null;
        }
        if (available != null && !receiptVersion.equals(available.version())) return false;
        String saved = InstallSessionRecord.readManifest(manifestStore(preferences));
        if (saved == null) return true;
        try {
            return UpdatePolicy.manifestBelongsToReceipt(UpdateManifest.parse(saved).version(), receiptVersion);
        } catch (IllegalArgumentException invalid) {
            return false;
        }
    }

    private void removeManifestIfReceiptVersion(String receiptVersion) {
        if (receiptVersion == null) return;
        InstallSessionRecord.clearManifestIfVersion(manifestStore(preferences), receiptVersion);
    }

    private boolean cacheMatches(UpdateManifest manifest) {
        File apk = new File(cacheDirectory, UpdatePolicy.apkName(manifest.version()));
        if (!apk.isFile() || apk.length() != manifest.size()) return false;
        try (InputStream input = new FileInputStream(apk)) {
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            byte[] buffer = new byte[32 * 1024];
            int count;
            while ((count = input.read(buffer)) != -1) digest.update(buffer, 0, count);
            return hex(digest.digest()).equals(manifest.sha256());
        } catch (IOException | RuntimeException | NoSuchAlgorithmException refused) {
            return false;
        }
    }

    private static String hex(byte[] bytes) {
        char[] digits = "0123456789abcdef".toCharArray();
        char[] output = new char[bytes.length * 2];
        for (int index = 0; index < bytes.length; index++) {
            int value = bytes[index] & 0xff;
            output[index * 2] = digits[value >>> 4];
            output[index * 2 + 1] = digits[value & 0x0f];
        }
        return new String(output);
    }

    private void applyBannerTheme() {
        boolean night = (activity.getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK)
            == Configuration.UI_MODE_NIGHT_YES;
        int ground = night ? 0xff1a1a1a : 0xfff7f7f7;
        int ink = night ? 0xfff5f5f5 : 0xff0a0a0a;
        int muted = night ? 0xffa3a3a3 : 0xff525252;
        int line = night ? 0xff2a2a2a : 0xffe8e8e8;
        bannerRow.setBackgroundColor(ground);
        bannerDivider.setBackgroundColor(line);
        bannerText.setTextColor(ink);
        bannerUpdate.setTextColor(ink);
        bannerLater.setTextColor(muted);
    }

    private void changed() {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(this::changed);
            return;
        }
        if (destroyed) return;
        renderBanner();
        renderDialog();
        Runnable listener = changeListener;
        if (listener != null) {
            try {
                listener.run();
            } catch (RuntimeException ignored) {
                // A closed bridge must not stop the updater.
            }
        }
    }

    private void renderBanner() {
        UpdateManifest manifest = available;
        int dismissed = preferences.getInt(DISMISSED, 0);
        boolean show = UpdatePolicy.shouldShowBanner(
            automaticUpdatesEnabled(),
            spaceVisible,
            manifest != null,
            manifest != null && UpdatePolicy.isDismissed(manifest.versionCode(), dismissed)
        );
        bannerRow.setVisibility(show ? View.VISIBLE : View.GONE);
        bannerDivider.setVisibility(show ? View.VISIBLE : View.GONE);
        bannerUpdate.setText(R.string.update_action);
        bannerLater.setText(R.string.update_not_now);
        if (show) bannerText.setText(UpdatePolicy.bannerText(manifest.version(), manifest.size()));
        boolean enabled = !isBusy() && state != UpdateState.CHECKING;
        bannerUpdate.setEnabled(enabled);
        bannerLater.setEnabled(enabled);
    }

    private void renderDialog() {
        if (destroyed || activity.isFinishing() || activity.isDestroyed()) return;
        UpdateDialogSpec spec = UpdateDialogSpec.forUpdate(
            state,
            failure,
            availableVersion(),
            availableSize(),
            progress,
            downloadCancelled,
            dialogLifecycle.isRequested(),
            textIsChinese()
        );
        if (!spec.visible) {
            dialogLifecycle.close();
            dismissDialog();
            return;
        }
        if (dialogLifecycle.shouldCreate()) createDialog(spec.title);
        dialog.setTitle(spec.title);
        dialogMessage.setText(spec.message);
        dialog.setCancelable(spec.cancelable);
        dialogProgress.setVisibility(spec.indeterminate || spec.horizontal ? View.VISIBLE : View.GONE);
        dialogProgress.setIndeterminate(spec.indeterminate);
        if (spec.horizontal) {
            dialogProgress.setMax(100);
            dialogProgress.setProgress(progress);
        }
        bindButton(dialogPositive, spec.positive, spec.positiveAction);
        bindButton(dialogNegative, spec.negative, spec.negativeAction);
        bindButton(dialogNeutral, spec.neutral, spec.neutralAction);
        boolean hasActions = spec.positiveAction != UpdateDialogSpec.Action.NONE
            || spec.negativeAction != UpdateDialogSpec.Action.NONE
            || spec.neutralAction != UpdateDialogSpec.Action.NONE;
        if (dialogButtonPanel != null) dialogButtonPanel.setVisibility(hasActions ? View.VISIBLE : View.GONE);
    }

    private void dismissDialog() {
        if (dialog != null) {
            dialog.dismiss();
            dialog = null;
        }
        dialogButtonPanel = null;
        dialogLifecycle.hidden();
    }

    private void createDialog(CharSequence initialTitle) {
        // The dialog theme, not the light Activity theme, owns every child view:
        // in dark mode the builder's context supplies the light-on-dark text and
        // progress colors that the dialog ground needs.
        AlertDialog.Builder builder = new AlertDialog.Builder(
            activity,
            androidx.appcompat.R.style.Theme_AppCompat_DayNight_Dialog
        );
        builder.setTitle(initialTitle);
        Context dialogContext = builder.getContext();

        LinearLayout content = new LinearLayout(dialogContext);
        content.setOrientation(LinearLayout.VERTICAL);
        int padding = dp(dialogContext, 24);
        content.setPadding(padding, dp(dialogContext, 4), padding, 0);
        dialogMessage = new TextView(dialogContext);
        dialogMessage.setTextSize(16);
        content.addView(
            dialogMessage,
            new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        );
        dialogProgress = new ProgressBar(dialogContext, null, android.R.attr.progressBarStyleHorizontal);
        int margin = dp(dialogContext, 16);
        LinearLayout.LayoutParams progressParams = new LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        );
        progressParams.topMargin = margin;
        content.addView(dialogProgress, progressParams);

        dialog = builder.setView(content).create();
        dialog.setOnCancelListener(
            ignored -> {
                if (state == UpdateState.DOWNLOADING) {
                    cancelDownload();
                } else if (state == UpdateState.PERMISSION_REQUIRED) {
                    cancelPermissionPrompt();
                } else {
                    if (state == UpdateState.INSTALLING) {
                        installDialogDismissed = UpdatePolicy.installDialogDismissed(
                            installDialogDismissed,
                            UpdatePolicy.InstallDialogEvent.USER_CLOSE
                        );
                    }
                    dialogLifecycle.close();
                    renderDialog();
                }
            }
        );
        dialog.show();
        dialogLifecycle.shown();
        dialogButtonPanel = dialog.findViewById(androidx.appcompat.R.id.buttonPanel);
        dialogPositive = dialog.getButton(DialogInterface.BUTTON_POSITIVE);
        dialogNegative = dialog.getButton(DialogInterface.BUTTON_NEGATIVE);
        dialogNeutral = dialog.getButton(DialogInterface.BUTTON_NEUTRAL);
        for (Button button : new Button[] { dialogPositive, dialogNegative, dialogNeutral }) {
            button.setAllCaps(false);
        }
    }

    private void bindButton(Button button, String label, UpdateDialogSpec.Action action) {
        button.setVisibility(action == UpdateDialogSpec.Action.NONE ? View.GONE : View.VISIBLE);
        button.setText(label);
        button.setEnabled(action != UpdateDialogSpec.Action.NONE);
        button.setOnClickListener(view -> performAction(action));
    }

    private void performAction(UpdateDialogSpec.Action action) {
        switch (action) {
            case CLOSE:
                if (state == UpdateState.INSTALLING) {
                    installDialogDismissed = UpdatePolicy.installDialogDismissed(
                        installDialogDismissed,
                        UpdatePolicy.InstallDialogEvent.USER_CLOSE
                    );
                }
                dialogLifecycle.close();
                renderDialog();
                break;
            case CANCEL_DOWNLOAD:
                cancelDownload();
                break;
            case CANCEL_PERMISSION:
                cancelPermissionPrompt();
                break;
            case RETRY_CHECK:
                check(true, null);
                break;
            case START_DOWNLOAD:
                if (failure == UpdateFailure.VERIFY || failure == UpdateFailure.DOWNLOAD) cached = false;
                beginDownload();
                break;
            case OPEN_SETTINGS:
                openInstallSettings();
                break;
            case INSTALL:
                if (cached) {
                    continueInstall();
                } else if (failure == UpdateFailure.PERMISSION) {
                    state = UpdateState.PERMISSION_REQUIRED;
                    changed();
                } else {
                    beginDownload();
                }
                break;
            case VIEW_RELEASES:
                openReleases();
                break;
            case NONE:
            default:
                break;
        }
    }

    private boolean textIsChinese() {
        return "zh".equals(
            activity.getResources().getConfiguration().getLocales().get(0).getLanguage()
        );
    }

    private int dp(Context context, int value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }

    private static final class VerificationFailed extends IOException {
    }

    private static final class StorageUnavailable extends IOException {
    }

    private static final class InstallAbandoned extends IOException {
    }

    private static final class InstallRecordUnavailable extends IOException {
    }

    private static final class DownloadCancelled extends IOException {
    }

}
