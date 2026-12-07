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
import java.util.concurrent.ThreadFactory;

/** Owns update checks, the verified APK cache, and Android's install session. */
final class AppUpdater {

    private static final String PREFS = "neha-updates";
    private static final String LAST_CHECK = "last_check_ms";
    private static final String DISMISSED = "dismissed_version_code";
    private static final String AVAILABLE_MANIFEST = "available_manifest";
    private static final int NETWORK_TIMEOUT_MS = 15000;
    private static final int MAX_MANIFEST_BYTES = 16 * 1024;
    private static final int MAX_REDIRECTS = 5;
    private static final String MANIFEST_URL =
        "https://github.com/suraciii/neha/releases/latest/download/android-latest.json";

    private static WeakReference<AppUpdater> active = new WeakReference<>(null);

    private enum State {
        IDLE,
        CHECKING,
        UP_TO_DATE,
        AVAILABLE,
        DOWNLOADING,
        VERIFYING,
        PERMISSION_REQUIRED,
        INSTALLING,
        READY_TO_INSTALL,
        ERROR
    }

    private enum Failure {
        CHECK,
        DOWNLOAD,
        VERIFY,
        STORAGE,
        CONFLICT,
        INSTALL,
        INCOMPATIBLE,
        UNSUPPORTED,
        PERMISSION
    }

    private enum DialogAction {
        NONE,
        CLOSE,
        CANCEL_DOWNLOAD,
        CANCEL_PERMISSION,
        RETRY_CHECK,
        START_DOWNLOAD,
        OPEN_SETTINGS,
        INSTALL,
        VIEW_RELEASES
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

    private volatile State state = State.IDLE;
    private volatile UpdateManifest available;
    private volatile boolean cached;
    private volatile Failure failure;
    private boolean checkHasManualCaller;
    private volatile int progress;
    private volatile boolean downloadCancelled;
    private volatile HttpURLConnection downloadConnection;
    private volatile boolean destroyed;
    private boolean spaceVisible;
    private final UpdateDialogLifecycle dialogLifecycle = new UpdateDialogLifecycle();
    private boolean awaitingPermissionResult;
    private AlertDialog dialog;
    private View dialogButtonPanel;
    private TextView dialogMessage;
    private ProgressBar dialogProgress;
    private Button dialogPositive;
    private Button dialogNegative;
    private Button dialogNeutral;
    private DialogAction positiveAction = DialogAction.NONE;
    private DialogAction negativeAction = DialogAction.NONE;
    private DialogAction neutralAction = DialogAction.NONE;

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
        if (UpdatePolicy.shouldContinueAfterResume(awaitingPermissionResult, hasInstallPermission())) {
            awaitingPermissionResult = false;
            continueInstall();
        }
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
        main.removeCallbacks(automaticCheck);
        checkCallbacks.finishAll();
        downloadCancelled = true;
        HttpURLConnection connection = downloadConnection;
        if (connection != null) connection.disconnect();
        io.shutdownNow();
        dismissDialog();
        if (active.get() == this) active.clear();
    }

    String currentVersion() {
        return BuildConfig.VERSION_NAME;
    }

    String channel() {
        return BuildConfig.UPDATE_CHANNEL;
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
            state = State.ERROR;
            failure = Failure.UNSUPPORTED;
            dialogLifecycle.request();
            changed();
            activity.openExternal(Uri.parse(UpdateManifest.releasesPageUrl()));
            if (callback != null) callback.run();
            return;
        }
        if (state == State.CHECKING) {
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
        if (!manual && !UpdatePolicy.shouldCheckSilently(now, lastCheck)) {
            scheduleAutomaticCheck(UpdatePolicy.nextAutomaticCheckDelayMs(false, now, lastCheck));
            if (callback != null) callback.run();
            return;
        }

        if (callback != null) checkCallbacks.add(callback);
        checkHasManualCaller = manual;
        preferences.edit().putLong(LAST_CHECK, now).apply();
        state = State.CHECKING;
        failure = null;
        progress = 0;
        if (manual) dialogLifecycle.request();
        changed();
        io.execute(
            () -> {
                try {
                    UpdateManifest manifest = fetchManifest();
                    if (!manifest.isCompatibleWith(Build.VERSION.SDK_INT)) {
                        onCheckIncompatible();
                    } else if (!manifest.isNewerThan(BuildConfig.VERSION_CODE, BuildConfig.VERSION_NAME)) {
                        onCheckWithoutUpdate();
                    } else {
                        onCheckAvailable(manifest);
                    }
                } catch (IOException | RuntimeException refused) {
                    onCheckFailure();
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
        if (state == State.CHECKING || isBusy()) {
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
        boolean list = manifest == null || failure == Failure.CONFLICT || failure == Failure.UNSUPPORTED;
        String url = list ? UpdateManifest.releasesPageUrl() : UpdateManifest.releasePageUrl(manifest.version());
        activity.openExternal(Uri.parse(url));
    }

    private boolean automaticUpdatesEnabled() {
        int flags = activity.getApplicationInfo().flags;
        boolean debuggable = (flags & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        return !debuggable && "stable".equals(BuildConfig.UPDATE_CHANNEL);
    }

    private boolean isBusy() {
        return state == State.DOWNLOADING
            || state == State.VERIFYING
            || state == State.PERMISSION_REQUIRED
            || state == State.INSTALLING;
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
        preferences.edit().remove(AVAILABLE_MANIFEST).apply();
        UpdatePolicy.prune(cacheDirectory, null);
    }

    private void onCheckWithoutUpdate() {
        main.post(
            () -> {
                if (destroyed) return;
                boolean manual = checkHasManualCaller;
                if (UpdatePolicy.shouldWithdrawAvailable(true, false)) clearAvailable();
                state = manual ? State.UP_TO_DATE : State.IDLE;
                failure = null;
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private void onCheckIncompatible() {
        main.post(
            () -> {
                if (destroyed) return;
                boolean manual = checkHasManualCaller;
                if (UpdatePolicy.shouldWithdrawAvailable(true, false)) clearAvailable();
                if (manual) {
                    state = State.ERROR;
                    failure = Failure.INCOMPATIBLE;
                    dialogLifecycle.request();
                } else {
                    state = State.IDLE;
                }
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private void onCheckFailure() {
        main.post(
            () -> {
                if (destroyed) return;
                boolean manual = checkHasManualCaller;
                failure = Failure.CHECK;
                if (UpdatePolicy.shouldWithdrawAvailable(false, false)) clearAvailable();
                if (manual) {
                    state = State.ERROR;
                    dialogLifecycle.request();
                } else if (available == null) {
                    state = State.IDLE;
                } else {
                    state = cached ? State.READY_TO_INSTALL : State.AVAILABLE;
                }
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private void onCheckAvailable(UpdateManifest manifest) {
        String keep = UpdatePolicy.apkName(manifest.version());
        UpdatePolicy.prune(cacheDirectory, keep);
        boolean validCache = cacheMatches(manifest);
        if (!validCache) new File(cacheDirectory, keep).delete();
        preferences.edit().putString(AVAILABLE_MANIFEST, manifest.toJson()).apply();
        main.post(
            () -> {
                if (destroyed) return;
                available = manifest;
                cached = validCache;
                state = validCache ? State.READY_TO_INSTALL : State.AVAILABLE;
                failure = null;
                changed();
                finishCheckCallbacks();
                rescheduleAutomaticCheck();
            }
        );
    }

    private UpdateManifest fetchManifest() throws IOException {
        HttpURLConnection connection = openConnection(MANIFEST_URL);
        try {
            ByteArrayOutputStream output = new ByteArrayOutputStream();
            try (InputStream input = connection.getInputStream()) {
                byte[] buffer = new byte[8192];
                int count;
                while ((count = input.read(buffer)) != -1) {
                    if (output.size() + count > MAX_MANIFEST_BYTES) throw new IOException("Manifest too large");
                    output.write(buffer, 0, count);
                }
            }
            return UpdateManifest.parse(new String(output.toByteArray(), StandardCharsets.UTF_8));
        } finally {
            connection.disconnect();
        }
    }

    private HttpURLConnection openConnection(String address) throws IOException {
        URL current = new URL(address);
        for (int redirects = 0; redirects <= MAX_REDIRECTS; redirects++) {
            if (!"https".equalsIgnoreCase(current.getProtocol()) || current.getUserInfo() != null) {
                throw new IOException("Unsafe update URL");
            }
            HttpURLConnection connection = (HttpURLConnection) current.openConnection();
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
                connection.disconnect();
                if (location == null) throw new IOException("Missing redirect");
                current = new URL(current, location);
                continue;
            }
            if (status != HttpURLConnection.HTTP_OK) {
                connection.disconnect();
                throw new IOException("Update HTTP " + status);
            }
            return connection;
        }
        throw new IOException("Too many update redirects");
    }

    private void restoreCache() {
        io.execute(
            () -> {
                if (!cacheDirectory.exists() && !cacheDirectory.mkdirs() && !cacheDirectory.isDirectory()) return;
                UpdatePolicy.clean(cacheDirectory, BuildConfig.VERSION_CODE);
                UpdateManifest manifest = null;
                String saved = preferences.getString(AVAILABLE_MANIFEST, null);
                if (saved != null) {
                    try {
                        UpdateManifest parsed = UpdateManifest.parse(saved);
                        if (parsed.isNewerThan(BuildConfig.VERSION_CODE, BuildConfig.VERSION_NAME)
                            && parsed.isCompatibleWith(Build.VERSION.SDK_INT)) {
                            manifest = parsed;
                        } else {
                            preferences.edit().remove(AVAILABLE_MANIFEST).apply();
                        }
                    } catch (IllegalArgumentException invalid) {
                        preferences.edit().remove(AVAILABLE_MANIFEST).apply();
                    }
                }
                boolean validCache = manifest != null && cacheMatches(manifest);
                if (manifest != null && !validCache) new File(cacheDirectory, UpdatePolicy.apkName(manifest.version())).delete();
                UpdateManifest restored = manifest;
                boolean restoredCache = validCache;
                main.post(
                    () -> {
                        if (destroyed) return;
                        if (restored != null) {
                            available = restored;
                            cached = restoredCache;
                            if (state == State.IDLE) state = restoredCache ? State.READY_TO_INSTALL : State.AVAILABLE;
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
        state = State.DOWNLOADING;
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
            connection = openConnection(manifest.apkUrl());
            downloadConnection = connection;
            long declared = connection.getContentLengthLong();
            if (declared >= 0 && declared != manifest.size()) throw new VerificationFailed();
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            long total = 0;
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
                    cached = true;
                    progress = 100;
                    if (downloadCancelled) {
                        state = State.AVAILABLE;
                        changed();
                    } else {
                        state = State.VERIFYING;
                        changed();
                        main.post(this::continueInstall);
                    }
                }
            );
        } catch (DownloadCancelled cancelled) {
            part.delete();
            main.post(
                () -> {
                    if (destroyed) return;
                    state = State.AVAILABLE;
                    progress = 0;
                    changed();
                }
            );
        } catch (VerificationFailed invalid) {
            part.delete();
            apk.delete();
            main.post(() -> downloadFailed(Failure.VERIFY));
        } catch (IOException | RuntimeException | NoSuchAlgorithmException refused) {
            part.delete();
            if (downloadCancelled) {
                main.post(
                    () -> {
                        if (destroyed) return;
                        state = State.AVAILABLE;
                        progress = 0;
                        changed();
                    }
                );
            } else {
                main.post(() -> downloadFailed(Failure.DOWNLOAD));
            }
        } finally {
            downloadConnection = null;
            if (connection != null) connection.disconnect();
        }
    }

    private void publishProgress(UpdateManifest manifest, long downloaded) {
        int percent = (int) Math.min(100L, downloaded * 100L / manifest.size());
        if (percent == progress) return;
        progress = percent;
        main.post(
            () -> {
                if (!destroyed && state == State.DOWNLOADING) changed();
            }
        );
    }

    private void downloadFailed(Failure reason) {
        if (destroyed) return;
        cached = false;
        state = State.ERROR;
        failure = reason;
        progress = 0;
        changed();
    }

    private void cancelDownload() {
        if (state != State.DOWNLOADING) return;
        downloadCancelled = true;
        HttpURLConnection connection = downloadConnection;
        if (connection != null) connection.disconnect();
        dialogLifecycle.close();
        dismissDialog();
        renderBanner();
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
            state = State.PERMISSION_REQUIRED;
            dialogLifecycle.request();
            changed();
            return;
        }
        state = State.INSTALLING;
        failure = null;
        dialogLifecycle.request();
        changed();
        io.execute(() -> writeSessionAndCommit(manifest));
    }

    private void writeSessionAndCommit(UpdateManifest manifest) {
        PackageInstaller installer = null;
        int sessionId = -1;
        PackageInstaller.Session session = null;
        boolean committed = false;
        try {
            installer = activity.getPackageManager().getPackageInstaller();
            PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
            params.setAppPackageName(activity.getPackageName());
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
            android.app.PendingIntent result = android.app.PendingIntent.getBroadcast(
                activity,
                sessionId,
                intent,
                android.app.PendingIntent.FLAG_UPDATE_CURRENT | android.app.PendingIntent.FLAG_MUTABLE
            );
            session.commit(result.getIntentSender());
            committed = true;
        } catch (VerificationFailed invalid) {
            new File(cacheDirectory, UpdatePolicy.apkName(manifest.version())).delete();
            main.post(() -> installFailed(Failure.VERIFY));
        } catch (FileNotFoundException missing) {
            main.post(
                () -> {
                    if (destroyed) return;
                    cached = false;
                    state = State.AVAILABLE;
                    failure = null;
                    changed();
                }
            );
        } catch (IOException | RuntimeException | NoSuchAlgorithmException refused) {
            main.post(() -> installFailed(Failure.INSTALL));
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

    private void installFailed(Failure reason) {
        if (destroyed) return;
        if (reason == Failure.VERIFY) cached = false;
        state = State.ERROR;
        failure = reason;
        changed();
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
            state = State.ERROR;
            failure = Failure.PERMISSION;
            changed();
        }
    }

    private void cancelPermissionPrompt() {
        awaitingPermissionResult = false;
        state = cached ? State.READY_TO_INSTALL : State.AVAILABLE;
        dialogLifecycle.close();
        changed();
    }

    static void deliverInstallResult(Context context, int status, Intent confirmation) {
        AppUpdater updater = active.get();
        if (updater != null) {
            updater.onInstallResult(status, confirmation);
            return;
        }
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION && confirmation != null) {
            try {
                confirmation.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                context.startActivity(confirmation);
            } catch (RuntimeException ignored) {
                // With no live activity there is no dialog to update.
            }
            return;
        }
        if (status == PackageInstaller.STATUS_SUCCESS || status == PackageInstaller.STATUS_FAILURE_CONFLICT) {
            File directory = new File(context.getCacheDir(), "updates");
            UpdatePolicy.prune(directory, null);
            context.getSharedPreferences(PREFS, 0).edit().remove(AVAILABLE_MANIFEST).apply();
        }
    }

    private void onInstallResult(int status, Intent confirmation) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(() -> onInstallResult(status, confirmation));
            return;
        }
        if (destroyed) return;
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            if (confirmation == null) {
                state = State.ERROR;
                failure = Failure.INSTALL;
                changed();
                return;
            }
            try {
                confirmation.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                activity.startActivity(confirmation);
            } catch (RuntimeException refused) {
                state = State.ERROR;
                failure = Failure.INSTALL;
                changed();
            }
            return;
        }
        if (status == PackageInstaller.STATUS_SUCCESS) {
            available = null;
            cached = false;
            state = State.IDLE;
            failure = null;
            dialogLifecycle.close();
            preferences.edit().remove(AVAILABLE_MANIFEST).apply();
            UpdatePolicy.prune(cacheDirectory, null);
            changed();
            return;
        }
        if (status == PackageInstaller.STATUS_FAILURE_ABORTED) {
            state = State.READY_TO_INSTALL;
            failure = null;
            changed();
            return;
        }
        if (status == PackageInstaller.STATUS_FAILURE_CONFLICT) {
            cached = false;
            available = null;
            state = State.ERROR;
            failure = Failure.CONFLICT;
            preferences.edit().remove(AVAILABLE_MANIFEST).apply();
            UpdatePolicy.prune(cacheDirectory, null);
            changed();
            return;
        }
        state = State.ERROR;
        failure = status == PackageInstaller.STATUS_FAILURE_STORAGE ? Failure.STORAGE : Failure.INSTALL;
        changed();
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
        int ground = night ? 0xff171717 : 0xffffffff;
        int ink = night ? 0xfff2f2f2 : 0xff000000;
        int muted = night ? 0xffb8b8b8 : 0xff5f5f5f;
        int line = night ? 0xff3a3a3a : 0xffd9d9d9;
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
    }

    private void renderBanner() {
        UpdateManifest manifest = available;
        int dismissed = preferences.getInt(DISMISSED, 0);
        boolean show = spaceVisible && manifest != null && !UpdatePolicy.isDismissed(manifest.versionCode(), dismissed);
        bannerRow.setVisibility(show ? View.VISIBLE : View.GONE);
        bannerDivider.setVisibility(show ? View.VISIBLE : View.GONE);
        bannerUpdate.setText(text("Update", "更新"));
        bannerLater.setText(text("Not now", "稍后"));
        if (show) bannerText.setText(UpdatePolicy.bannerText(manifest.version(), manifest.size(), textIsChinese()));
        boolean enabled = !isBusy() && state != State.CHECKING;
        bannerUpdate.setEnabled(enabled);
        bannerLater.setEnabled(enabled);
    }

    private void renderDialog() {
        if (destroyed) return;
        String title = "Neha";
        String message = "";
        String positive = "";
        String negative = "";
        String neutral = "";
        positiveAction = DialogAction.NONE;
        negativeAction = DialogAction.NONE;
        neutralAction = DialogAction.NONE;
        boolean indeterminate = false;
        boolean horizontal = false;
        boolean cancelable = true;

        switch (state) {
            case CHECKING:
                message = text("Checking for updates…", "正在检查更新…");
                negative = text("Close", "关闭");
                negativeAction = DialogAction.CLOSE;
                indeterminate = true;
                break;
            case UP_TO_DATE:
                message = text("Up to date", "已是最新版本");
                positive = text("Close", "关闭");
                positiveAction = DialogAction.CLOSE;
                break;
            case AVAILABLE:
                if (dialogLifecycle.isRequested() && available != null) {
                    message = text(
                        "Neha v" + available.version() + " is available (" + formattedSize(available.size()) + ")",
                        "Neha v" + available.version() + " 可用（" + formattedSize(available.size()) + "）"
                    );
                    positive = text("Update", "更新");
                    positiveAction = DialogAction.START_DOWNLOAD;
                    negative = text("Not now", "稍后");
                    negativeAction = DialogAction.CLOSE;
                }
                break;
            case DOWNLOADING:
                message = downloadCancelled
                    ? text("Cancelling…", "正在取消…")
                    : text("Downloading v" + available.version() + " (" + progress + "%)", "正在下载 v" + available.version() + "（" + progress + "%）");
                negative = text("Cancel", "取消");
                negativeAction = DialogAction.CANCEL_DOWNLOAD;
                horizontal = true;
                cancelable = !downloadCancelled;
                break;
            case VERIFYING:
                message = text("Verifying update…", "正在校验更新包…");
                indeterminate = true;
                cancelable = false;
                break;
            case PERMISSION_REQUIRED:
                message = text("Allow Neha to install app updates to continue", "允许 Neha 安装应用更新以继续");
                positive = text("Open settings", "前往设置");
                positiveAction = DialogAction.OPEN_SETTINGS;
                negative = text("Cancel", "取消");
                negativeAction = DialogAction.CANCEL_PERMISSION;
                break;
            case INSTALLING:
                message = text("Follow Android's prompt to install Neha v" + available.version() + ".", "请按 Android 提示安装 Neha v" + available.version() + "。");
                indeterminate = true;
                cancelable = false;
                break;
            case READY_TO_INSTALL:
                if (dialogLifecycle.isRequested() && available != null) {
                    message = text("Neha v" + available.version() + " is downloaded", "Neha v" + available.version() + " 已下载");
                    positive = text("Install", "安装");
                    positiveAction = DialogAction.INSTALL;
                    negative = text("Not now", "稍后");
                    negativeAction = DialogAction.CLOSE;
                }
                break;
            case ERROR:
                title = text("Update", "更新");
                message = errorMessage();
                if (failure == Failure.CHECK) {
                    positive = text("Retry", "重试");
                    positiveAction = DialogAction.RETRY_CHECK;
                } else if (failure == Failure.DOWNLOAD || failure == Failure.VERIFY) {
                    positive = text("Retry", "重试");
                    positiveAction = DialogAction.START_DOWNLOAD;
                } else if (failure == Failure.STORAGE || failure == Failure.INSTALL || failure == Failure.PERMISSION) {
                    positive = text("Retry", "重试");
                    positiveAction = DialogAction.INSTALL;
                    if (failure == Failure.STORAGE || failure == Failure.INSTALL) {
                        neutral = text("View releases", "查看发布页");
                        neutralAction = DialogAction.VIEW_RELEASES;
                    }
                } else {
                    positive = text("View releases", "查看发布页");
                    positiveAction = DialogAction.VIEW_RELEASES;
                }
                negative = text("Close", "关闭");
                negativeAction = DialogAction.CLOSE;
                break;
            case IDLE:
            default:
                dialogLifecycle.close();
                break;
        }

        if (!dialogLifecycle.isRequested()) {
            dismissDialog();
            return;
        }
        if (dialogLifecycle.shouldCreate()) createDialog();
        dialog.setTitle(title);
        dialogMessage.setText(message);
        dialog.setCancelable(cancelable);
        dialogProgress.setVisibility(indeterminate || horizontal ? View.VISIBLE : View.GONE);
        dialogProgress.setIndeterminate(indeterminate);
        if (horizontal) {
            dialogProgress.setMax(100);
            dialogProgress.setProgress(progress);
        }
        bindButton(dialogPositive, positive, positiveAction);
        bindButton(dialogNegative, negative, negativeAction);
        bindButton(dialogNeutral, neutral, neutralAction);
        boolean hasActions = positiveAction != DialogAction.NONE
            || negativeAction != DialogAction.NONE
            || neutralAction != DialogAction.NONE;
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

    private void createDialog() {
        LinearLayout content = new LinearLayout(activity);
        content.setOrientation(LinearLayout.VERTICAL);
        int padding = dp(24);
        content.setPadding(padding, dp(4), padding, 0);
        dialogMessage = new TextView(activity);
        dialogMessage.setTextSize(16);
        content.addView(
            dialogMessage,
            new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
        );
        dialogProgress = new ProgressBar(activity, null, android.R.attr.progressBarStyleHorizontal);
        int margin = dp(16);
        LinearLayout.LayoutParams progressParams = new LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        );
        progressParams.topMargin = margin;
        content.addView(dialogProgress, progressParams);

        dialog = new AlertDialog.Builder(activity, androidx.appcompat.R.style.Theme_AppCompat_DayNight_Dialog)
            .setView(content)
            .create();
        dialog.setOnCancelListener(
            ignored -> {
                if (state == State.DOWNLOADING) {
                    cancelDownload();
                } else if (state == State.PERMISSION_REQUIRED) {
                    cancelPermissionPrompt();
                } else {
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

    private void bindButton(Button button, String label, DialogAction action) {
        button.setVisibility(action == DialogAction.NONE ? View.GONE : View.VISIBLE);
        button.setText(label);
        button.setEnabled(action != DialogAction.NONE);
        button.setOnClickListener(view -> performAction(action));
    }

    private void performAction(DialogAction action) {
        switch (action) {
            case CLOSE:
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
                if (failure == Failure.VERIFY || failure == Failure.DOWNLOAD) cached = false;
                beginDownload();
                break;
            case OPEN_SETTINGS:
                openInstallSettings();
                break;
            case INSTALL:
                if (cached) {
                    continueInstall();
                } else if (failure == Failure.PERMISSION) {
                    state = State.PERMISSION_REQUIRED;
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

    private String errorMessage() {
        if (failure == Failure.CHECK) {
            return text("Could not check for updates. Check your connection and try again.", "无法检查更新。请检查网络后重试。");
        }
        if (failure == Failure.DOWNLOAD) {
            return text("The update could not be downloaded. Check your connection or free storage, then try again.", "无法下载更新包。请检查网络或释放存储空间后重试。");
        }
        if (failure == Failure.VERIFY) {
            return text("Update verification failed. The downloaded file was discarded.", "更新包校验失败，已删除下载的文件。");
        }
        if (failure == Failure.STORAGE) {
            return text("Not enough storage to install the update. Free some space and try again.", "存储空间不足，无法安装更新。请释放空间后重试。");
        }
        if (failure == Failure.CONFLICT) {
            return text(
                "This build uses a different signature and cannot update in place",
                "当前安装包签名与官方版本不一致，无法直接覆盖更新"
            );
        }
        if (failure == Failure.INCOMPATIBLE) {
            return text("This update requires a newer version of Android.", "此更新需要更高版本的 Android。");
        }
        if (failure == Failure.UNSUPPORTED) {
            return text("Development and test builds do not update automatically", "当前为开发/测试构建，不支持自动更新");
        }
        if (failure == Failure.PERMISSION) {
            return text("Android could not open the install-permission screen.", "无法打开 Android 安装权限设置。");
        }
        return text("Android could not install the update. Try again, or view the official releases.", "Android 无法安装更新。请重试或查看官方发布页。");
    }

    private String formattedSize(long bytes) {
        return UpdatePolicy.formatSize(bytes);
    }

    private boolean textIsChinese() {
        return "zh".equals(activity.getResources().getConfiguration().locale.getLanguage());
    }

    private String text(String english, String chinese) {
        return textIsChinese() ? chinese : english;
    }

    private int dp(int value) {
        return Math.round(value * activity.getResources().getDisplayMetrics().density);
    }

    private static final class VerificationFailed extends IOException {
    }

    private static final class DownloadCancelled extends IOException {
    }

}
