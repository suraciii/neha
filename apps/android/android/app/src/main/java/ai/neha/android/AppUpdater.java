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
import androidx.core.view.ViewCompat;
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
    private static final String NIGHTLY_FEED_URL =
        BuildConfig.NIGHTLY_FEED_URL.replaceAll("/+$", "");
    private static final String MANIFEST_URL =
        RELEASE_BASE_URL + "/latest/download/android-latest.json";
    private static final String NIGHTLY_MANIFEST_URL =
        NIGHTLY_FEED_URL.isEmpty() ? "" : NIGHTLY_FEED_URL + "/android-latest.json";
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

    private final AppUpdaterState machine = new AppUpdaterState();
    private volatile HttpURLConnection downloadConnection;
    private volatile Runnable changeListener;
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
        machine.setNightlyTrack(UpdatePolicy.isNightlyTrack(BuildConfig.VERSION_NAME));
        bannerUpdate.setOnClickListener(view -> startUpdate());
        bannerLater.setOnClickListener(view -> dismissAvailable());
        applyBannerTheme();
    }

    void start() {
        restoreCache();
        if (automaticUpdatesEnabled()) scheduleAutomaticCheck(UpdatePolicy.FIRST_CHECK_DELAY_MS);
    }

    void onResume() {
        AppUpdaterState.ResumeAction action = machine.onResume(hasInstallPermission());
        if (action == AppUpdaterState.ResumeAction.CONTINUE_INSTALL) {
            continueInstall();
        } else if (action == AppUpdaterState.ResumeAction.RECOVERED_TO_READY) {
            changed();
            runDeferredCleanup();
        }
    }

    void onPause() {
        machine.onPause();
    }

    void onConfigurationChanged() {
        applyBannerTheme();
        dismissDialog();
        changed();
    }

    void setSpaceVisible(boolean visible) {
        if (machine.isDestroyed()) return;
        machine.setSpaceVisible(visible);
        spaceShell.setVisibility(visible ? View.VISIBLE : View.INVISIBLE);
        changed();
    }

    void destroy() {
        machine.destroy();
        main.removeCallbacks(automaticCheck);
        checkCallbacks.finishAll();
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

    private static boolean isNightlyChannel() {
        return "nightly".equals(BuildConfig.UPDATE_CHANNEL);
    }

    /** Whether this build receives Beta updates, with the build's own default. */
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
        if (machine.isDestroyed() || machine.isBusy() || receiveBeta() == enabled) return;
        preferences.edit().putBoolean(RECEIVE_BETA, enabled).apply();
        AppUpdaterState.ChannelSwitchOutcome outcome = machine.onChannelSwitched();
        if (outcome == AppUpdaterState.ChannelSwitchOutcome.IGNORED) return;
        clearAvailablePersistence();
        changed();
        if (outcome == AppUpdaterState.ChannelSwitchOutcome.SWITCHED_CANCELLED_CHECK) {
            finishCheckCallbacks();
        }
        if (automaticUpdatesEnabled()) check(false, null);
    }

    String stateName() {
        return machine.stateName();
    }

    String availableVersion() {
        return machine.availableVersion();
    }

    int availableVersionCode() {
        return machine.availableVersionCode();
    }

    long availableSize() {
        return machine.availableSize();
    }

    boolean isCached() {
        return machine.isCached();
    }

    String failureName() {
        return machine.failureName();
    }

    boolean isSupported() {
        return automaticUpdatesEnabled();
    }

    void check(boolean manual, Runnable callback) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(() -> check(manual, callback));
            return;
        }
        long now = System.currentTimeMillis();
        long lastCheck = preferences.getLong(LAST_CHECK, 0);
        AppUpdaterState.CheckDecision decision = machine.beginCheck(
            manual,
            automaticUpdatesEnabled(),
            now,
            lastCheck
        );
        switch (decision.action) {
            case DESTROYED:
                if (callback != null) callback.run();
                return;
            case UNSUPPORTED:
                changed();
                if (callback != null) callback.run();
                return;
            case JOIN_IN_FLIGHT:
                changed();
                if (callback != null) checkCallbacks.add(callback);
                return;
            case BUSY:
                if (manual) {
                    changed();
                } else {
                    scheduleAutomaticCheck(decision.retryDelayMs);
                }
                if (callback != null) callback.run();
                return;
            case DEFER_COOLDOWN:
                scheduleAutomaticCheck(decision.retryDelayMs);
                if (callback != null) callback.run();
                return;
            case START:
            default:
                break;
        }

        final int generation = decision.generation;
        if (callback != null) checkCallbacks.add(callback);
        preferences.edit().putLong(LAST_CHECK, now).apply();
        changed();
        io.execute(
            () -> {
                if (!machine.isCurrentGeneration(generation)) return;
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
        if (machine.isDestroyed()) return;
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(this::startUpdate);
            return;
        }
        switch (machine.startUpdate(automaticUpdatesEnabled())) {
            case CHECK_MANUAL:
                check(true, null);
                break;
            case SHOW_DIALOG:
                changed();
                break;
            case CONTINUE_INSTALL:
                continueInstall();
                break;
            case BEGIN_DOWNLOAD:
                beginDownload();
                break;
            case IGNORED:
            default:
                break;
        }
    }

    void openReleases() {
        if (machine.isDestroyed()) return;
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(this::openReleases);
            return;
        }
        activity.openExternal(Uri.parse(machine.releasesUrl()));
    }

    private boolean automaticUpdatesEnabled() {
        int flags = activity.getApplicationInfo().flags;
        boolean debuggable = (flags & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        return UpdatePolicy.supportsAutomaticUpdates(
            debuggable,
            BuildConfig.UPDATE_CHANNEL,
            NIGHTLY_FEED_URL
        );
    }

    private boolean isBusy() {
        return machine.isBusy();
    }

    private void scheduleAutomaticCheck(long delayMs) {
        main.removeCallbacks(automaticCheck);
        if (automaticUpdatesEnabled() && !machine.isDestroyed()) main.postDelayed(automaticCheck, delayMs);
    }

    private void rescheduleAutomaticCheck() {
        long now = System.currentTimeMillis();
        scheduleAutomaticCheck(
            UpdatePolicy.nextAutomaticCheckDelayMs(false, now, preferences.getLong(LAST_CHECK, 0))
        );
    }

    private void finishCheckCallbacks() {
        checkCallbacks.finishAll();
    }

    private void clearAvailablePersistence() {
        InstallSessionRecord.clearManifest(manifestStore(preferences));
        pruneInBackground(null);
    }

    private void onCheckWithoutUpdate(int generation) {
        main.post(
            () -> {
                AppUpdaterState.CheckResultEffect effect = machine.onCheckWithoutUpdate(generation);
                if (effect == AppUpdaterState.CheckResultEffect.STALE) return;
                if (effect == AppUpdaterState.CheckResultEffect.APPLIED_CLEAR_AVAILABLE) {
                    clearAvailablePersistence();
                }
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private void onCheckIncompatible(int generation) {
        main.post(
            () -> {
                AppUpdaterState.CheckResultEffect effect = machine.onCheckIncompatible(generation);
                if (effect == AppUpdaterState.CheckResultEffect.STALE) return;
                if (effect == AppUpdaterState.CheckResultEffect.APPLIED_CLEAR_AVAILABLE) {
                    clearAvailablePersistence();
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
                AppUpdaterState.CheckResultEffect effect = machine.onCheckFailure(generation);
                if (effect == AppUpdaterState.CheckResultEffect.STALE) return;
                if (effect == AppUpdaterState.CheckResultEffect.APPLIED_CLEAR_AVAILABLE) {
                    clearAvailablePersistence();
                }
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private void onCheckAvailable(int generation, UpdateManifest manifest) {
        if (!machine.isCurrentGeneration(generation)) return;
        String keep = UpdatePolicy.apkName(manifest.version());
        UpdatePolicy.prune(cacheDirectory, keep);
        boolean validCache = cacheMatches(manifest);
        if (!validCache) new File(cacheDirectory, keep).delete();
        main.post(
            () -> {
                if (!machine.onCheckAvailable(generation, manifest, validCache)) return;
                InstallSessionRecord.writeManifest(manifestStore(preferences), manifest.toJson());
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private UpdateManifest fetchManifest() throws IOException {
        if (isNightlyChannel()) {
            if (NIGHTLY_MANIFEST_URL.isEmpty()) {
                throw new IOException("Nightly update feed is not configured");
            }
            return fetchNightlyManifestAt(NIGHTLY_MANIFEST_URL);
        }
        if (receiveBeta()) {
            String newest = fetchBetaVersion();
            if (newest != null) {
                UpdateManifest beta = fetchReleaseManifestAt(
                    RELEASE_BASE_URL + "/download/v" + newest + "/android-latest.json"
                );
                if (beta != null && newest.equals(beta.version())) return beta;
            }
        }
        // Before the first Stable release this read is a 404, which is not a
        // failure: the shell has no update yet.
        return fetchReleaseManifestAt(MANIFEST_URL);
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

    private UpdateManifest fetchReleaseManifestAt(String address) throws IOException {
        String body = fetchText(address, MAX_MANIFEST_BYTES);
        return body == null ? null : UpdateManifest.parseRelease(body);
    }

    private UpdateManifest fetchNightlyManifestAt(String address) throws IOException {
        String body = fetchText(address, MAX_MANIFEST_BYTES);
        return body == null ? null : UpdateManifest.parseNightly(body);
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
            if (cancellable && machine.isDownloadCancelled()) throw new DownloadCancelled();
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
                if (cancellable && machine.isDownloadCancelled()) throw cancelConnection(connection);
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
                if (cancellable && machine.isDownloadCancelled()) throw cancelConnection(connection);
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
        final int generation = machine.checkGeneration();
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
                        && (parsed.isNightly()
                            || !UpdateManifest.isPrerelease(parsed.version())
                            || receiveBeta());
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
                        if (machine.onCacheRestored(generation, restored, restoredCache)) changed();
                    }
                );
            }
        );
    }

    private void dismissAvailable() {
        UpdateManifest manifest = machine.available();
        if (manifest == null) return;
        preferences.edit().putInt(DISMISSED, manifest.versionCode()).apply();
        changed();
    }

    private void beginDownload() {
        UpdateManifest manifest = machine.beginDownload();
        if (manifest == null) return;
        changed();
        io.execute(() -> download(manifest));
    }

    private void download(UpdateManifest manifest) {
        File part = new File(cacheDirectory, UpdatePolicy.partName(manifest.version()));
        File apk = new File(cacheDirectory, UpdatePolicy.apkName(manifest.version()));
        HttpURLConnection connection = null;
        try {
            String baseUrl = manifest.isNightly() ? NIGHTLY_FEED_URL : RELEASE_BASE_URL;
            connection = openConnection(manifest.apkUrl(baseUrl), true);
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
                    if (machine.isDownloadCancelled()) throw new DownloadCancelled();
                    total += count;
                    if (total > manifest.size() || total > UpdateManifest.MAX_APK_BYTES) throw new VerificationFailed();
                    output.write(buffer, 0, count);
                    digest.update(buffer, 0, count);
                    publishProgress(manifest, total);
                }
                output.flush();
                output.getFD().sync();
            }
            if (machine.isDownloadCancelled()) throw new DownloadCancelled();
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
                    if (machine.isDestroyed()) return;
                    boolean proceed = machine.onDownloadVerifiedRename();
                    changed();
                    if (proceed) main.post(this::continueInstall);
                }
            );
        } catch (DownloadCancelled cancelled) {
            part.delete();
            main.post(
                () -> {
                    if (machine.onDownloadCancelled()) changed();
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
            if (machine.isDownloadCancelled()) {
                main.post(
                    () -> {
                        if (machine.onDownloadCancelled()) changed();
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
        if (!machine.updateDownloadProgress(downloaded, manifest.size())) return;
        main.post(
            () -> {
                if (!machine.isDestroyed() && machine.state() == UpdateState.DOWNLOADING) changed();
            }
        );
    }

    private void downloadFailed(UpdateFailure reason) {
        if (machine.onDownloadFailed(reason)) changed();
    }

    private void cancelDownload() {
        AppUpdaterState.CancelDownloadResult result = machine.cancelDownload();
        if (result == AppUpdaterState.CancelDownloadResult.IGNORED) return;
        // disconnect() can wait on the downloading thread's connection lock, so it
        // never runs on the UI thread. The single-threaded io executor cannot
        // preempt its own blocked download, so a disposable daemon thread does it.
        if (result == AppUpdaterState.CancelDownloadResult.CANCELLED_FIRST) {
            disconnectInBackground(downloadConnection);
        }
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
        UpdateManifest manifest = machine.available();
        if (manifest == null || !machine.isCached() || machine.isDestroyed()) return;
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(this::continueInstall);
            return;
        }
        AppUpdaterState.ContinueInstallAction action = machine.beginInstall(hasInstallPermission());
        if (action == AppUpdaterState.ContinueInstallAction.IGNORED) return;
        changed();
        if (action == AppUpdaterState.ContinueInstallAction.START_SESSION) {
            io.execute(() -> writeSessionAndCommit(manifest));
        }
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
        machine.setCurrentSessionId(attemptId);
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
            if (machine.shouldAbandonInstallWrite(attemptId)) {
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
            machine.clearSessionInFlight();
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
                    if (!machine.onInstallCacheMissing()) return;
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
        if (!machine.onInstallFailed(reason)) return;
        clearPendingInstallFor(attemptId);
        changed();
        runDeferredCleanup();
    }

    /** Abandons a session whose write or commit no longer belongs to the current attempt. */
    private void abortInstallWrite(int attemptId) {
        clearPendingInstallFor(attemptId);
        if (machine.onAbortInstallWrite()) {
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
            machine.onOpenInstallSettingsSucceeded();
        } catch (RuntimeException refused) {
            machine.onOpenInstallSettingsFailed();
            changed();
        }
    }

    private void cancelPermissionPrompt() {
        machine.onCancelPermissionPrompt();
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
        if (updater != null && updater.machine.isDestroyed()) updater = null;
        int liveSession = updater == null ? -1 : updater.machine.currentSessionId();
        boolean liveAttempting = updater != null && updater.machine.isSessionInFlight();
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
        if (updater != null && !updater.machine.isDestroyed()) {
            updater.main.post(() -> updater.applyCommittedReceipt(sessionId, status));
            return true;
        }
        return false;
    }

    private static AppUpdaterState.InstallOutcome installOutcomeFor(int status) {
        if (status == PackageInstaller.STATUS_SUCCESS) return AppUpdaterState.InstallOutcome.SUCCESS;
        if (status == PackageInstaller.STATUS_FAILURE_ABORTED) return AppUpdaterState.InstallOutcome.ABORTED;
        if (status == PackageInstaller.STATUS_FAILURE_CONFLICT) return AppUpdaterState.InstallOutcome.CONFLICT;
        if (status == PackageInstaller.STATUS_FAILURE_STORAGE) return AppUpdaterState.InstallOutcome.STORAGE_FAILURE;
        return AppUpdaterState.InstallOutcome.OTHER_FAILURE;
    }

    private void onInstallResult(int sessionId, int status, Intent confirmation) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(() -> onInstallResult(sessionId, status, confirmation));
            return;
        }
        if (machine.isDestroyed()) return;
        if (!UpdatePolicy.isCurrentInstallResult(sessionId, machine.currentSessionId())) {
            // A receipt from an older session must not overwrite this attempt.
            return;
        }
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            boolean launched = false;
            if (confirmation != null) {
                try {
                    confirmation.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                    activity.startActivity(confirmation);
                    launched = true;
                } catch (RuntimeException refused) {
                    launched = false;
                }
            }
            if (
                machine.onInstallPendingUserAction(sessionId, launched)
                    == AppUpdaterState.PendingActionEffect.PROMPT_FAILED
            ) {
                clearCommittedInstallIfMatches(activity.getApplicationContext(), sessionId);
                changed();
            }
            return;
        }
        AppUpdaterState.TerminalResultEffect effect =
            machine.onTerminalInstallResult(sessionId, installOutcomeFor(status));
        if (effect == AppUpdaterState.TerminalResultEffect.IGNORED) return;
        clearCommittedInstallIfMatches(activity.getApplicationContext(), sessionId);
        runDeferredCleanup();
        if (
            effect == AppUpdaterState.TerminalResultEffect.SUCCESS_CLEAR
                || effect == AppUpdaterState.TerminalResultEffect.CONFLICT_CLEAR
        ) {
            InstallSessionRecord.clearManifest(manifestStore(preferences));
            pruneInBackground(null);
        }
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
        if (machine.isDestroyed()) return;
        UpdatePolicy.CommittedReceiptAction action = UpdatePolicy.committedReceiptAction(
            false,
            status == PackageInstaller.STATUS_FAILURE_ABORTED
        );
        String receiptVersion = clearCommittedInstallIfMatches(activity.getApplicationContext(), sessionId);
        boolean owns = UpdatePolicy.committedReceiptOwnsLive(
            sessionId,
            machine.currentSessionId(),
            machine.isSessionInFlight()
        )
            && !isBusy()
            && liveVersionMatchesReceipt(receiptVersion);
        if (
            action == UpdatePolicy.CommittedReceiptAction.END_SESSION
                && (status == PackageInstaller.STATUS_SUCCESS || status == PackageInstaller.STATUS_FAILURE_CONFLICT)
        ) {
            if (
                UpdatePolicy.shouldDeferCommittedCacheCleanup(
                    sessionId,
                    machine.currentSessionId(),
                    machine.isSessionInFlight(),
                    isBusy()
                )
            ) {
                deferCommittedCacheCleanup(receiptVersion);
            } else {
                removeReceiptCache(receiptVersion);
            }
        }
        if (!owns) return;
        machine.onCommittedReceiptOwned();
        if (action == UpdatePolicy.CommittedReceiptAction.KEEP_VERIFIED_APK) {
            UpdateManifest manifest = machine.available();
            if (manifest == null) return;
            // The hash of a 128 MiB APK belongs on the io thread; the main thread
            // only publishes the resulting state.
            io.execute(
                () -> {
                    boolean valid = cacheMatches(manifest);
                    main.post(
                        () -> {
                            if (machine.onCommittedAbortChecked(sessionId, manifest, valid)) {
                                changed();
                            }
                        }
                    );
                }
            );
            return;
        }
        AppUpdaterState.InstallOutcome outcome = installOutcomeFor(status);
        machine.onCommittedTerminalOwned(outcome);
        if (
            outcome == AppUpdaterState.InstallOutcome.SUCCESS
                || outcome == AppUpdaterState.InstallOutcome.CONFLICT
        ) {
            removeManifestIfReceiptVersion(receiptVersion);
        }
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
        if (machine.isDestroyed()) return;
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
                    machine.currentSessionId(),
                    machine.isSessionInFlight(),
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
        machine.deferCleanup(version);
    }

    /** Runs only after a live attempt ends, so no new `.part` or target is in use. */
    private void runDeferredCleanup() {
        String version = machine.consumeDeferredCleanupVersion();
        if (version != null) removeReceiptCache(version);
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
        UpdateManifest live = machine.available();
        if (receiptVersion == null) {
            return live == null && InstallSessionRecord.readManifest(manifestStore(preferences)) == null;
        }
        if (live != null && !receiptVersion.equals(live.version())) return false;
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
        if (machine.isDestroyed()) return;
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
        UpdateManifest manifest = machine.available();
        int dismissed = preferences.getInt(DISMISSED, 0);
        boolean show = UpdatePolicy.shouldShowBanner(
            automaticUpdatesEnabled(),
            machine.isSpaceVisible(),
            manifest != null,
            manifest != null && UpdatePolicy.isDismissed(manifest.versionCode(), dismissed)
        );
        int bannerVisibility = bannerRow.getVisibility();
        int dividerVisibility = bannerDivider.getVisibility();
        bannerRow.setVisibility(show ? View.VISIBLE : View.GONE);
        bannerDivider.setVisibility(show ? View.VISIBLE : View.GONE);
        if (
            bannerVisibility != bannerRow.getVisibility() ||
            dividerVisibility != bannerDivider.getVisibility()
        ) {
            ViewCompat.requestApplyInsets(spaceShell);
        }
        boolean ready = manifest != null && machine.isCached();
        bannerUpdate.setText(ready ? R.string.update_install : R.string.update_action);
        bannerLater.setText(R.string.update_not_now_symbol);
        bannerLater.setContentDescription(activity.getString(R.string.update_not_now));
        if (show) {
            bannerText.setText(
                ready
                    ? UpdatePolicy.bannerReadyText(manifest.version())
                    : UpdatePolicy.bannerText(manifest.version(), manifest.size())
            );
        }
        boolean enabled = !isBusy() && machine.state() != UpdateState.CHECKING;
        bannerUpdate.setEnabled(enabled);
        bannerLater.setEnabled(enabled);
    }

    private void renderDialog() {
        if (machine.isDestroyed() || activity.isFinishing() || activity.isDestroyed()) return;
        UpdateDialogLifecycle dialogLifecycle = machine.dialogLifecycle();
        UpdateDialogSpec spec = UpdateDialogSpec.forUpdate(
            machine.state(),
            machine.failure(),
            availableVersion(),
            availableSize(),
            machine.progress(),
            machine.isDownloadCancelled(),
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
        View titleView = dialog.findViewById(androidx.appcompat.R.id.alertTitle);
        if (titleView != null) {
            if (spec.titleAccessibility != null && !spec.titleAccessibility.isEmpty()) {
                titleView.setContentDescription(spec.titleAccessibility);
            } else {
                titleView.setContentDescription(null);
            }
        }
        boolean hasMessage = spec.message != null && !spec.message.isEmpty();
        dialogMessage.setText(hasMessage ? spec.message : "");
        dialogMessage.setVisibility(hasMessage ? View.VISIBLE : View.GONE);
        LinearLayout.LayoutParams progressParams =
            (LinearLayout.LayoutParams) dialogProgress.getLayoutParams();
        progressParams.topMargin = hasMessage ? dp(dialog.getContext(), 16) : 0;
        dialogProgress.setLayoutParams(progressParams);
        dialog.setCancelable(spec.cancelable);
        dialogProgress.setVisibility(spec.indeterminate || spec.horizontal ? View.VISIBLE : View.GONE);
        dialogProgress.setIndeterminate(spec.indeterminate);
        if (spec.horizontal) {
            dialogProgress.setMax(100);
            dialogProgress.setProgress(machine.progress());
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
        machine.dialogLifecycle().hidden();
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
                if (machine.state() == UpdateState.DOWNLOADING) {
                    cancelDownload();
                } else if (machine.state() == UpdateState.PERMISSION_REQUIRED) {
                    cancelPermissionPrompt();
                } else {
                    machine.onUserCloseDialog();
                    renderDialog();
                }
            }
        );
        dialog.show();
        machine.dialogLifecycle().shown();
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
                machine.onUserCloseDialog();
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
                machine.prepareRetryDownload();
                beginDownload();
                break;
            case OPEN_SETTINGS:
                openInstallSettings();
                break;
            case INSTALL:
                if (machine.isCached()) {
                    continueInstall();
                } else if (machine.failure() == UpdateFailure.PERMISSION) {
                    machine.onRetryPermissionFromError();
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
