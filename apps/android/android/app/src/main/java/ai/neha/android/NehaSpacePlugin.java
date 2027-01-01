package ai.neha.android;

import android.Manifest;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.PowerManager;
import android.provider.Settings;
import android.webkit.CookieManager;
import androidx.activity.result.ActivityResult;
import androidx.core.content.ContextCompat;
import com.getcapacitor.JSArray;
import com.getcapacitor.JSObject;
import com.getcapacitor.PermissionState;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.ActivityCallback;
import com.getcapacitor.annotation.CapacitorPlugin;
import com.getcapacitor.annotation.Permission;
import com.getcapacitor.annotation.PermissionCallback;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
import java.util.List;
import java.util.concurrent.atomic.AtomicLong;
import org.json.JSONObject;

/**
 * The shell half of Neha's Android app.
 *
 * <p>This plugin is available only to the bundled chooser and error pages. The
 * Space's own page runs in a separate WebView without this bridge: the Space is
 * user-supplied, so it may use its own client but never the shell's native
 * operations.
 */
@CapacitorPlugin(
    name = "NehaSpace",
    permissions = {
        @Permission(alias = "camera", strings = { Manifest.permission.CAMERA }),
        @Permission(alias = "notifications", strings = { Manifest.permission.POST_NOTIFICATIONS })
    }
)
public class NehaSpacePlugin extends Plugin {

    private static final int NETWORK_TIMEOUT_MS = 5000;
    private static final int MAX_BOOTSTRAP_BYTES = 64 * 1024;
    private static final int MAX_CATALOG_BYTES = 1_000_000;
    private static final int CATALOG_TIMEOUT_MS = 4000;
    private static final long BACKGROUND_CATALOG_INTERVAL_MS = 5000;
    private static final AtomicLong LAST_BACKGROUND_CATALOG = new AtomicLong();
    private static final String CAMERA_PERMISSION_DENIED = "CAMERA_PERMISSION_DENIED";
    private static final String NOTIFICATION_PERMISSION_DENIED = "NOTIFICATION_PERMISSION_DENIED";

    private SpaceStore store;
    private AppUpdater updateUpdater;
    private Runnable updateListener;
    private Runnable pushListener;
    private CustomTabsAuth authController;
    private Runnable authEndedListener;

    private interface DirectPushTask {
        void run(PushHttpClient.Transport transport) throws Exception;
    }

    private interface DirectPushCompletion {
        void complete(String error);
    }

    @Override
    public void load() {
        store = new SpaceStore(getContext());
        registerUpdateListener();
        registerPushListener();
        registerAuthListener();
    }

    @Override
    protected void handleOnStart() {
        super.handleOnStart();
        registerUpdateListener();
        registerPushListener();
        registerAuthListener();
        try {
            BuiltInPushManager.ensureBackground(getContext());
        } catch (RuntimeException ignored) {
            // Restoring delivery must never block the chooser.
        }
    }

    @Override
    protected void handleOnDestroy() {
        clearUpdateListener();
        clearPushListener();
        clearAuthListener();
        super.handleOnDestroy();
    }

    @PluginMethod
    public void state(PluginCall call) {
        call.resolve(stateObject());
    }

    /**
     * Re-reads the Hosted Deployment catalogs this device may sync and returns
     * the saved list the chooser should show. Offline, signed-out, or refused
     * answers leave the saved list untouched.
     */
    @PluginMethod
    public void syncCatalog(PluginCall call) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        activity.runOnUiThread(() -> {
            if (!isBundledPage()) {
                call.reject(getContext().getString(R.string.error_catalog_bundled_only));
                return;
            }
            call.setKeepAlive(true);
            new Thread(
                () -> {
                    try {
                        syncCatalogWithNetwork(store);
                    } catch (RuntimeException ignored) {
                        // A malformed answer or exhausted bridge leaves the list as saved.
                    }
                    MainActivity current = shell();
                    if (current == null) {
                        call.setKeepAlive(false);
                        call.resolve(stateObject());
                        return;
                    }
                    current.runOnUiThread(
                        () -> {
                            call.setKeepAlive(false);
                            call.resolve(stateObject());
                        }
                    );
                },
                "neha-space-catalog"
            ).start();
        });
    }

    private JSObject stateObject() {
        SpaceList list = store.spaces();
        JSArray spaces = new JSArray();
        for (String origin : list.origins()) {
            JSObject space = new JSObject();
            space.put("origin", origin);
            space.put("label", label(origin, list));
            space.put("active", origin.equals(list.activeOrigin()));
            space.put("direct", list.isDirect(origin));
            spaces.put(space);
        }
        JSObject result = new JSObject();
        Object active = list.activeOrigin();
        result.put("origin", active == null ? JSONObject.NULL : active);
        result.put("spaces", spaces);
        result.put("active", active == null ? JSONObject.NULL : active);
        result.put("limit", SpaceList.MAX_SPACES);
        return result;
    }

    @PluginMethod
    public void connect(PluginCall call) {
        String rawAddress = call.getString("address");
        String code = ConnectCode.extract(rawAddress);
        if (code != null || ConnectCode.isMixedLink(rawAddress)) {
            connectDirect(call, rawAddress, code);
            return;
        }
        SpaceAddress address;
        try {
            address = SpaceAddress.parse(rawAddress);
        } catch (IllegalArgumentException refused) {
            call.reject(addressErrorMessage(refused));
            return;
        }
        MainActivity activity = shell();
        if (activity == null) {
            call.reject(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        // The saved list already knows the refusals a save would meet. They stay
        // a hint, not a verdict: a deployment root is never saved, so it may
        // still reach its Console with the cap full or a sibling port saved
        // under the same hostname.
        SpaceList saved = store.spaces();
        String refusal = !saved.contains(address.origin())
                && saved.origins().size() >= SpaceList.MAX_SPACES
            ? getContext().getString(R.string.error_space_limit, SpaceList.MAX_SPACES)
            : saved.hasHostnameConflict(address.origin())
                ? getContext().getString(R.string.error_hostname_conflict)
                : null;
        call.setKeepAlive(true);
        new Thread(
            () -> {
                AddressKind kind = classifyAddress(address.origin());
                // A deployment root is the Account's entry point, not a Space:
                // it serves the bridge-less Console, and its one-time
                // /__auth handoff to a Space only completes from the root
                // overlay. Saving it as a Space would render the Console in the
                // Space WebView, where that handoff can only leave the app.
                if (kind != null && kind.deploymentRoot != null) {
                    MainActivity rootShell = shell();
                    if (rootShell == null) {
                        call.setKeepAlive(false);
                        call.reject(getContext().getString(R.string.error_shell_unavailable));
                        return;
                    }
                    rootShell.runOnUiThread(
                        () -> {
                            call.setKeepAlive(false);
                            call.resolve();
                            if (rootShell.isFinishing() || rootShell.isDestroyed()) return;
                            // Keep the entry page the reader supplied (/device,
                            // /reset, a Console section); openDeploymentRoot
                            // falls back to Your Spaces for anything else.
                            rootShell.openDeploymentRoot(kind.deploymentRoot, address.page());
                        }
                    );
                    return;
                }
                if (refusal != null) {
                    // The address is no deployment root, so the hint stands.
                    call.setKeepAlive(false);
                    call.reject(refusal);
                    return;
                }
                try {
                    if (!store.add(address.origin())) {
                        call.setKeepAlive(false);
                        call.reject(
                            getContext().getString(
                                R.string.error_space_limit,
                                SpaceList.MAX_SPACES
                            )
                        );
                        return;
                    }
                } catch (IllegalArgumentException refused) {
                    call.setKeepAlive(false);
                    call.reject(addressErrorMessage(refused));
                    return;
                }
                if (kind != null && kind.space != null) {
                    store.setBootstrap(address.origin(), kind.space);
                }
                MainActivity current = shell();
                if (current == null) {
                    call.setKeepAlive(false);
                    call.reject(getContext().getString(R.string.error_shell_unavailable));
                    return;
                }
                current.runOnUiThread(
                    () -> {
                        registerAuthListener();
                        call.setKeepAlive(false);
                        call.resolve();
                        if (address.origin().equals(store.spaces().activeOrigin())) {
                            current.openSpace(address.page(), false);
                        }
                    }
                );
            },
            "neha-space-bootstrap"
        ).start();
    }

    /**
     * Pairs this device through a direct connect code, typed or scanned. The
     * activity asks the user first in a native dialog, so the chooser never
     * learns the code's meaning; the call stays alive until the pairing ends
     * one way or another. A link that claims a code but carries none is
     * refused rather than opened as a web page.
     */
    private void connectDirect(PluginCall call, String rawAddress, String code) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        if (code == null) {
            call.reject(getContext().getString(R.string.direct_code_invalid));
            return;
        }
        SpaceAddress web = null;
        try {
            web = SpaceAddress.parse(rawAddress);
        } catch (IllegalArgumentException bareCode) {
            // A bare code names no web host; that is the usual case.
        }
        final String webOrigin = web == null ? null : web.origin();
        call.setKeepAlive(true);
        activity.runOnUiThread(
            () -> {
                if (!isBundledPage()) {
                    call.setKeepAlive(false);
                    call.reject(getContext().getString(R.string.error_scan_bundled_only));
                    return;
                }
                activity.confirmDirectPair(
                    code,
                    webOrigin,
                    new DirectSession.PairCallback() {
                        @Override
                        public void paired(String peerOrigin, String displayName) {
                            // The activity opens the Space itself; the chooser
                            // treats the resolved call as the handoff.
                            call.setKeepAlive(false);
                            call.resolve();
                        }

                        @Override
                        public void cancelled() {
                            call.setKeepAlive(false);
                            call.reject("", "DIRECT_PAIR_CANCELLED");
                        }

                        @Override
                        public void refused(int messageRes) {
                            call.setKeepAlive(false);
                            call.reject(getContext().getString(messageRes));
                        }
                    }
                );
            }
        );
    }

    /**
     * Scans the QR code a desktop's Connect a phone dialog shows and returns the
     * exact text to the chooser. The chooser then calls {@link #connect} with
     * that text, so the Space address rules and saved-Space flow stay in one
     * place.
     */
    @PluginMethod
    public void scanQr(PluginCall call) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        // The bridge exists only in the chooser WebView, and the local URL check
        // keeps the activity result away from any page that is not bundled.
        activity.runOnUiThread(
            () -> {
                if (!isBundledPage()) {
                    call.reject(getContext().getString(R.string.error_scan_bundled_only));
                    return;
                }
                if (
                    ContextCompat.checkSelfPermission(getContext(), Manifest.permission.CAMERA) ==
                    PackageManager.PERMISSION_GRANTED
                ) {
                    launchScanner(call);
                } else {
                    // Ask only for this tap. The user's answer arrives in the
                    // permission callback; nothing else waits on the camera.
                    requestPermissionForAlias("camera", call, "cameraPermissionResult");
                }
            }
        );
    }

    @PermissionCallback
    private void cameraPermissionResult(PluginCall call) {
        if (call == null) return;
        if (getPermissionState("camera") == PermissionState.GRANTED) {
            launchScanner(call);
            return;
        }
        call.reject(
            getContext().getString(R.string.camera_permission_message),
            CAMERA_PERMISSION_DENIED
        );
    }

    private void launchScanner(PluginCall call) {
        startActivityForResult(call, new Intent(getContext(), ScanActivity.class), "scanResult");
    }

    @ActivityCallback
    private void scanResult(PluginCall call, ActivityResult result) {
        if (call == null) return;
        Intent data = result.getData();
        if (result.getResultCode() != android.app.Activity.RESULT_OK) {
            int errorRes = data == null ? 0 : data.getIntExtra(ScanActivity.EXTRA_SCAN_ERROR, 0);
            if (errorRes != 0) {
                call.reject(getContext().getString(errorRes));
                return;
            }
            JSObject cancelled = new JSObject();
            cancelled.put("cancelled", true);
            call.resolve(cancelled);
            return;
        }
        String value = data == null ? null : data.getStringExtra(ScanActivity.EXTRA_SCANNED_TEXT);
        if (value == null || value.trim().isEmpty()) {
            call.reject(getContext().getString(R.string.error_scan_empty));
            return;
        }
        JSObject scanned = new JSObject();
        scanned.put("value", value);
        call.resolve(scanned);
    }

    @PluginMethod
    public void switchSpace(PluginCall call) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        String origin;
        try {
            origin = SpaceAddress.parse(call.getString("origin")).origin();
        } catch (IllegalArgumentException refused) {
            call.reject(addressErrorMessage(refused));
            return;
        }
        String saved = store.switchTo(origin);
        if (saved == null) {
            call.reject(getContext().getString(R.string.error_space_not_saved));
            return;
        }
        call.resolve();
        activity.openSpace(saved + "/");
    }

    @PluginMethod
    public void forget(PluginCall call) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        String origin;
        try {
            origin = SpaceAddress.parse(call.getString("origin")).origin();
        } catch (IllegalArgumentException refused) {
            call.reject(addressErrorMessage(refused));
            return;
        }
        SpaceList snapshot = store.spaces();
        String saved = snapshot.savedOrigin(origin);
        if (saved == null) {
            call.reject(getContext().getString(R.string.error_space_not_saved));
            return;
        }
        String savedAddressMode = snapshot.addressModeOf(saved);
        if (snapshot.isDirect(saved)) {
            // A direct Space has no web session to sign out of. Remove any
            // push subscription through a short foreground bridge first, then
            // forget the pairing; its computer keeps the device listed until
            // the user removes it there.
            call.setKeepAlive(true);
            Runnable forget = () -> forgetDirect(saved, activity, call);
            if (
                UnifiedPushManager.hasRecord(getContext(), saved)
                    || BuiltInPushManager.hasRecord(getContext(), saved)
            ) {
                runDirectPush(
                    activity,
                    saved,
                    transport -> {
                        UnifiedPushManager.cleanupForForget(
                            getContext(),
                            saved,
                            transport
                        );
                        BuiltInPushManager.cleanupForForget(
                            getContext(),
                            saved,
                            transport
                        );
                    },
                    error -> {
                        if (error != null) {
                            // No bridge: still unregister the distributor and
                            // remove local keys before the pairing goes away.
                            UnifiedPushManager.cleanupForForget(getContext(), saved);
                            BuiltInPushManager.cleanupForForget(getContext(), saved);
                        }
                        forget.run();
                    }
                );
            } else {
                forget.run();
            }
            return;
        }
        call.setKeepAlive(true);
        new Thread(
            () -> {
                // Clean up both notification transports BEFORE revoking the
                // Space session cookie.
                UnifiedPushManager.cleanupForForget(getContext(), saved);
                BuiltInPushManager.cleanupForForget(getContext(), saved);
                boolean logoutConfirmed = signOut(saved, savedAddressMode);
                MainActivity current = shell();
                if (current == null) {
                    call.setKeepAlive(false);
                    call.reject(getContext().getString(R.string.error_shell_unavailable));
                    return;
                }
                current.runOnUiThread(
                    () -> {
                        SpaceList list = store.spaces();
                        String active = list.activeOrigin();
                        boolean removedActive = saved.equals(active);
                        if (!store.forget(saved)) {
                            call.setKeepAlive(false);
                            call.reject(getContext().getString(R.string.error_space_not_saved));
                            return;
                        }
                        JSObject result = new JSObject();
                        result.put("logoutConfirmed", logoutConfirmed);
                        call.setKeepAlive(false);
                        call.resolve(result);
                        if (removedActive) {
                            current.showChooser(logoutConfirmed ? null : "?notice=logout-unconfirmed");
                        }
                    }
                );
            },
            "neha-space-signout"
        ).start();
    }

    private void forgetDirect(String saved, MainActivity activity, PluginCall call) {
        DirectSession session = activity.directSession();
        if (session == null) {
            call.setKeepAlive(false);
            call.reject(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        session.forget(
            saved,
            () -> {
                SpaceList current = store.spaces();
                boolean removedActive = saved.equals(current.activeOrigin());
                if (!store.forget(saved)) {
                    call.setKeepAlive(false);
                    call.reject(getContext().getString(R.string.error_space_not_saved));
                    return;
                }
                JSObject result = new JSObject();
                result.put("logoutConfirmed", true);
                call.setKeepAlive(false);
                call.resolve(result);
                if (removedActive) activity.showChooser();
            }
        );
    }

    @PluginMethod
    public void retry(PluginCall call) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        call.resolve();
        activity.retrySpace();
    }

    @PluginMethod
    public void choose(PluginCall call) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        call.resolve();
        activity.showChooser();
    }

    @PluginMethod
    public void updateState(PluginCall call) {
        onBundledPage(
            call,
            () -> {
                AppUpdater updater = updater(call);
                if (updater != null) call.resolve(updateState(updater));
            }
        );
    }

    @PluginMethod
    public void checkUpdate(PluginCall call) {
        onBundledPage(
            call,
            () -> {
                AppUpdater updater = updater(call);
                if (updater == null) return;
                call.setKeepAlive(true);
                updater.check(
                    true,
                    () -> {
                        call.setKeepAlive(false);
                        call.resolve(updateState(updater));
                    }
                );
            }
        );
    }

    @PluginMethod
    public void startUpdate(PluginCall call) {
        onBundledPage(
            call,
            () -> {
                AppUpdater updater = updater(call);
                if (updater == null) return;
                call.resolve();
                updater.startUpdate();
            }
        );
    }

    @PluginMethod
    public void setReceiveBeta(PluginCall call) {
        onBundledPage(
            call,
            () -> {
                AppUpdater updater = updater(call);
                if (updater == null) return;
                Boolean enabled = call.getBoolean("enabled");
                if (enabled == null) {
                    call.reject(getContext().getString(R.string.error_receive_beta_invalid));
                    return;
                }
                updater.setReceiveBeta(enabled.booleanValue());
                call.resolve(updateState(updater));
            }
        );
    }

    @PluginMethod
    public void pushState(PluginCall call) {
        onBundledPage(call, R.string.error_push_bundled_only, () -> call.resolve(buildPushState()));
    }

    @PluginMethod
    public void setPushDistributor(PluginCall call) {
        onBundledPage(
            call,
            R.string.error_push_bundled_only,
            () -> {
                String distributor = call.getString("distributor");
                if (
                    distributor == null
                        || !UnifiedPushManager.setDefaultDistributor(getContext(), distributor)
                ) {
                    call.reject(getContext().getString(R.string.error_push_distributor_required));
                    return;
                }
                BuiltInPushManager.setTransport(getContext(), distributor);
                call.resolve(buildPushState());
            }
        );
    }

    @PluginMethod
    public void setPushTransport(PluginCall call) {
        onBundledPage(
            call,
            R.string.error_push_bundled_only,
            () -> {
                String transport = call.getString("transport");
                if (BuiltInPushManager.TRANSPORT_BUILTIN.equals(transport)) {
                    BuiltInPushManager.setTransport(getContext(), transport);
                    call.resolve(buildPushState());
                    return;
                }
                if (
                    transport == null
                        || !UnifiedPushManager.setDefaultDistributor(getContext(), transport)
                ) {
                    call.reject(getContext().getString(R.string.error_push_distributor_required));
                    return;
                }
                BuiltInPushManager.setTransport(getContext(), transport);
                call.resolve(buildPushState());
            }
        );
    }

    @PluginMethod
    public void setPushRealtime(PluginCall call) {
        onBundledPage(
            call,
            R.string.error_push_bundled_only,
            () -> {
                Boolean enabled = call.getBoolean("enabled");
                if (enabled == null) {
                    call.reject(getContext().getString(R.string.error_push_bundled_only));
                    return;
                }
                BuiltInPushManager.setRealTime(getContext(), enabled.booleanValue());
                call.resolve(buildPushState());
            }
        );
    }

    @PluginMethod
    public void openBatterySettings(PluginCall call) {
        onBundledPage(
            call,
            R.string.error_push_bundled_only,
            () -> {
                MainActivity activity = shell();
                if (activity == null) {
                    call.reject(getContext().getString(R.string.error_shell_unavailable));
                    return;
                }
                try {
                    activity.startActivity(
                        new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
                    );
                    call.resolve();
                } catch (RuntimeException failed) {
                    try {
                        activity.startActivity(
                            new Intent(
                                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                Uri.parse("package:" + getContext().getPackageName())
                            )
                        );
                        call.resolve();
                    } catch (RuntimeException second) {
                        call.reject(getContext().getString(R.string.error_push_unavailable));
                    }
                }
            }
        );
    }

    @PluginMethod
    public void setPushCustomRelay(PluginCall call) {
        onBundledPage(
            call,
            R.string.error_push_bundled_only,
            () -> {
                String url = PushRelayProtocol.normalizeCustomRelayUrl(call.getString("url"));
                String token = PushRelayProtocol.normalizeCustomRelayToken(call.getString("token"));
                if (url == null || token == null) {
                    call.reject(
                        getContext().getString(R.string.error_push_custom_relay_invalid)
                    );
                    return;
                }
                if (!BuiltInPushManager.setCustomRelay(getContext(), url, token)) {
                    call.reject(getContext().getString(R.string.error_push_unavailable));
                    return;
                }
                call.resolve(buildPushState());
            }
        );
    }

    @PluginMethod
    public void clearPushCustomRelay(PluginCall call) {
        onBundledPage(
            call,
            R.string.error_push_bundled_only,
            () -> {
                if (!BuiltInPushManager.clearCustomRelay(getContext())) {
                    call.reject(getContext().getString(R.string.error_push_unavailable));
                    return;
                }
                call.resolve(buildPushState());
            }
        );
    }

    @PluginMethod
    public void setPushEnabled(PluginCall call) {
        onBundledPage(
            call,
            R.string.error_push_bundled_only,
            () -> {
                String originRaw = call.getString("origin");
                Boolean enabled = call.getBoolean("enabled");
                if (originRaw == null || enabled == null) {
                    call.reject(getContext().getString(R.string.error_push_unavailable));
                    return;
                }
                String origin;
                try {
                    origin = SpaceAddress.parse(originRaw).origin();
                } catch (IllegalArgumentException refused) {
                    call.reject(addressErrorMessage(refused));
                    return;
                }
                if (store.savedOrigin(origin) == null) {
                    call.reject(getContext().getString(R.string.error_space_not_saved));
                    return;
                }
                if (
                    enabled.booleanValue()
                        && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                        && ContextCompat.checkSelfPermission(
                            getContext(),
                            Manifest.permission.POST_NOTIFICATIONS
                        ) != PackageManager.PERMISSION_GRANTED
                ) {
                    requestPermissionForAlias("notifications", call, "notificationPermissionResult");
                    return;
                }
                applyPushEnabled(
                    call,
                    origin,
                    enabled.booleanValue(),
                    call.getString("distributor"),
                    call.getString("transport")
                );
            }
        );
    }

    @PermissionCallback
    private void notificationPermissionResult(PluginCall call) {
        if (call == null) return;
        if (getPermissionState("notifications") != PermissionState.GRANTED) {
            call.reject(
                getContext().getString(R.string.push_permission_denied),
                NOTIFICATION_PERMISSION_DENIED
            );
            return;
        }
        String originRaw = call.getString("origin");
        if (originRaw == null) {
            call.reject(getContext().getString(R.string.error_push_unavailable));
            return;
        }
        String origin;
        try {
            origin = SpaceAddress.parse(originRaw).origin();
        } catch (IllegalArgumentException refused) {
            call.reject(addressErrorMessage(refused));
            return;
        }
        if (store.savedOrigin(origin) == null) {
            call.reject(getContext().getString(R.string.error_space_not_saved));
            return;
        }
        applyPushEnabled(
            call,
            origin,
            true,
            call.getString("distributor"),
            call.getString("transport")
        );
    }

    private void applyPushEnabled(
        PluginCall call,
        String origin,
        boolean enabled,
        String distributor,
        String transport
    ) {
        call.setKeepAlive(true);
        Context context = getContext();
        boolean direct = store.spaces().isDirect(origin);
        String chosen = transport;
        if (chosen == null || chosen.isEmpty()) chosen = distributor;
        if (enabled && (chosen == null || chosen.isEmpty())) {
            chosen = selectedTransport();
        }
        if (
            enabled
                && BuiltInPushManager.TRANSPORT_BUILTIN.equals(chosen)
                && !BuiltInPushManager.isAvailable(context, store.spaces(), origin)
        ) {
            call.setKeepAlive(false);
            call.reject(context.getString(R.string.error_push_builtin_unavailable));
            return;
        }
        final String chosenTransport = chosen;
        if (direct) {
            MainActivity activity = shell();
            if (activity == null) {
                call.setKeepAlive(false);
                call.reject(context.getString(R.string.error_shell_unavailable));
                return;
            }
            final boolean builtInSelected = BuiltInPushManager.TRANSPORT_BUILTIN.equals(
                chosenTransport
            );
            runDirectPush(
                activity,
                origin,
                directTransport -> {
                    if (enabled) {
                        if (builtInSelected) {
                            UnifiedPushManager.cleanupForForget(
                                context,
                                origin,
                                directTransport
                            );
                            BuiltInPushManager.enable(context, origin, directTransport);
                        } else {
                            BuiltInPushManager.cleanupForForget(
                                context,
                                origin,
                                directTransport
                            );
                            UnifiedPushManager.enable(
                                context,
                                origin,
                                distributor,
                                directTransport
                            );
                        }
                    } else {
                        UnifiedPushManager.cleanupForForget(context, origin, directTransport);
                        BuiltInPushManager.cleanupForForget(
                            context,
                            origin,
                            directTransport
                        );
                    }
                },
                error -> {
                    call.setKeepAlive(false);
                    if (error == null) call.resolve(buildPushState());
                    else call.reject(error);
                }
            );
            return;
        }
        new Thread(
            () -> {
                try {
                    if (enabled) {
                        if (BuiltInPushManager.TRANSPORT_BUILTIN.equals(chosenTransport)) {
                            // One active transport per Space: clear any old
                            // UnifiedPush registration before creating a relay channel.
                            UnifiedPushManager.cleanupForForget(context, origin);
                            BuiltInPushManager.enable(context, origin);
                        } else {
                            BuiltInPushManager.disable(context, origin);
                            UnifiedPushManager.enable(context, origin, chosenTransport);
                        }
                    } else {
                        UnifiedPushManager.disable(context, origin);
                        BuiltInPushManager.disable(context, origin);
                    }
                    MainActivity current = shell();
                    if (current == null) {
                        call.setKeepAlive(false);
                        call.reject(context.getString(R.string.error_shell_unavailable));
                        return;
                    }
                    current.runOnUiThread(() -> {
                        call.setKeepAlive(false);
                        call.resolve(buildPushState());
                    });
                } catch (IllegalStateException refused) {
                    MainActivity current = shell();
                    String msg = refused.getMessage() == null
                        ? context.getString(R.string.error_push_unavailable)
                        : refused.getMessage();
                    if (current != null) {
                        current.runOnUiThread(() -> {
                            call.setKeepAlive(false);
                            call.reject(msg);
                        });
                    } else {
                        call.setKeepAlive(false);
                        call.reject(msg);
                    }
                }
            },
            "neha-push-toggle"
        ).start();
    }

    /** Runs one direct-Space push operation through a temporary foreground bridge, then stops it. */
    private void runDirectPush(
        MainActivity activity,
        String origin,
        DirectPushTask task,
        DirectPushCompletion completion
    ) {
        DirectSession session = activity.directSession();
        if (session == null) {
            completion.complete(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        activity.runOnUiThread(
            () -> session.withBridge(
                origin,
                new DirectSession.BridgeCallback() {
                    @Override
                    public void ready(BridgeInfo bridge, String cookieHeader) {
                        PushHttpClient.Transport transport =
                            PushHttpClient.bridgeTransport(bridge, cookieHeader);
                        new Thread(
                            () -> {
                                String error = null;
                                try {
                                    task.run(transport);
                                } catch (IllegalStateException refused) {
                                    error = refused.getMessage() == null
                                        ? getContext().getString(R.string.error_push_unavailable)
                                        : refused.getMessage();
                                } catch (Exception failed) {
                                    error = getContext().getString(R.string.error_push_unavailable);
                                }
                                String failure = error;
                                activity.runOnUiThread(
                                    () -> {
                                        session.finishTemporaryBridge(origin);
                                        completion.complete(failure);
                                    }
                                );
                            },
                            "neha-direct-push"
                        ).start();
                    }

                    @Override
                    public void unavailable() {
                        completion.complete(getContext().getString(R.string.error_push_unavailable));
                    }
                }
            )
        );
    }

    private JSObject buildPushState() {
        Context context = getContext();
        SpaceList saved = store.spaces();
        java.util.List<UnifiedPushManager.Distributor> installed =
            UnifiedPushManager.listDistributors(context);
        String defaultDist = UnifiedPushManager.defaultDistributor(context, installed);
        boolean builtInAvailable = BuiltInPushManager.anyAvailable(context);
        String transport = resolveSelectedTransport(context, installed, defaultDist, builtInAvailable);
        JSArray distributors = new JSArray();
        for (UnifiedPushManager.Distributor dist : installed) {
            JSObject entry = new JSObject();
            entry.put("pkg", dist.packageName);
            entry.put("label", dist.label);
            distributors.put(entry);
        }
        java.util.List<String> origins = saved.origins();
        java.util.List<UnifiedPushManager.SpacePushState> upStates =
            UnifiedPushManager.statesForSpaces(context, origins);
        java.util.List<BuiltInPushManager.SpacePushState> builtInStates =
            BuiltInPushManager.statesForSpaces(context, origins);
        java.util.Map<String, UnifiedPushManager.SpacePushState> upByOrigin =
            new java.util.HashMap<>();
        for (UnifiedPushManager.SpacePushState item : upStates) {
            upByOrigin.put(item.origin, item);
        }
        java.util.Map<String, BuiltInPushManager.SpacePushState> builtInByOrigin =
            new java.util.HashMap<>();
        for (BuiltInPushManager.SpacePushState item : builtInStates) {
            builtInByOrigin.put(item.origin, item);
        }
        JSArray spaces = new JSArray();
        for (String origin : origins) {
            UnifiedPushManager.SpacePushState up = upByOrigin.get(origin);
            BuiltInPushManager.SpacePushState builtIn = builtInByOrigin.get(origin);
            boolean builtInEnabled = builtIn != null && builtIn.enabled;
            boolean upEnabled = !builtInEnabled && up != null && up.enabled;
            JSObject entry = new JSObject();
            entry.put("origin", origin);
            entry.put("label", label(origin, saved));
            entry.put("enabled", builtInEnabled || upEnabled);
            entry.put("status", builtInEnabled ? builtIn.status : (upEnabled ? up.status : "off"));
            String distributor = upEnabled ? up.distributor : null;
            entry.put("distributor", distributor == null ? JSONObject.NULL : distributor);
            entry.put(
                "transport",
                builtInEnabled
                    ? BuiltInPushManager.TRANSPORT_BUILTIN
                    : (upEnabled ? "unifiedpush" : JSONObject.NULL)
            );
            entry.put("builtInAvailable", BuiltInPushManager.isAvailable(context, saved, origin));
            spaces.put(entry);
        }
        JSObject builtInInfo = new JSObject();
        builtInInfo.put("available", builtInAvailable);
        builtInInfo.put("realtime", BuiltInPushManager.isRealTime(context));
        builtInInfo.put("batteryOptimizationIgnored", isIgnoringBatteryOptimizations(context));
        boolean customConfigured = BuiltInPushManager.hasCustomRelay(context);
        String customUrl = BuiltInPushManager.customRelayUrl(context);
        JSObject customRelay = new JSObject();
        customRelay.put("configured", customConfigured);
        customRelay.put("url", customUrl == null ? JSONObject.NULL : customUrl);
        JSObject result = new JSObject();
        result.put("distributors", distributors);
        result.put("defaultDistributor", defaultDist == null ? JSONObject.NULL : defaultDist);
        result.put("transport", transport == null ? JSONObject.NULL : transport);
        result.put("builtIn", builtInInfo);
        result.put("customRelay", customRelay);
        result.put("spaces", spaces);
        return result;
    }

    private String resolveSelectedTransport(
        Context context,
        java.util.List<UnifiedPushManager.Distributor> installed,
        String defaultDist,
        boolean builtInAvailable
    ) {
        String savedTransport = BuiltInPushManager.savedTransport(context);
        if (
            BuiltInPushManager.TRANSPORT_BUILTIN.equals(savedTransport)
                && (builtInAvailable || installed.isEmpty())
        ) {
            return BuiltInPushManager.TRANSPORT_BUILTIN;
        }
        if (savedTransport != null) {
            for (UnifiedPushManager.Distributor dist : installed) {
                if (dist.packageName.equals(savedTransport)) return savedTransport;
            }
        }
        if (!installed.isEmpty() && defaultDist != null) return defaultDist;
        return builtInAvailable || installed.isEmpty()
            ? BuiltInPushManager.TRANSPORT_BUILTIN
            : null;
    }

    private String selectedTransport() {
        Context context = getContext();
        java.util.List<UnifiedPushManager.Distributor> installed =
            UnifiedPushManager.listDistributors(context);
        String defaultDist = UnifiedPushManager.defaultDistributor(context, installed);
        return resolveSelectedTransport(
            context,
            installed,
            defaultDist,
            BuiltInPushManager.anyAvailable(context)
        );
    }

    private boolean isIgnoringBatteryOptimizations(Context context) {
        try {
            PowerManager manager = (PowerManager) context.getSystemService(
                Context.POWER_SERVICE
            );
            return manager != null
                && manager.isIgnoringBatteryOptimizations(context.getPackageName());
        } catch (RuntimeException ignored) {
            return false;
        }
    }

    private void registerPushListener() {
        if (pushListener != null) return;
        pushListener = () -> {
            MainActivity activity = shell();
            if (activity == null) return;
            activity.runOnUiThread(() -> {
                try {
                    if (!isBundledPage()) return;
                    notifyListeners("pushChanged", buildPushState());
                } catch (RuntimeException ignored) {
                    // The bridge may be tearing down.
                }
            });
        };
        UnifiedPushManager.setChangeListener(pushListener);
        BuiltInPushManager.setChangeListener(pushListener);
    }

    private void clearPushListener() {
        if (pushListener != null) {
            UnifiedPushManager.setChangeListener(null);
            BuiltInPushManager.setChangeListener(null);
            pushListener = null;
        }
    }

    private void onBundledPage(PluginCall call, Runnable action) {
        onBundledPage(call, R.string.error_updates_bundled_only, action);
    }

    private void onBundledPage(PluginCall call, int bundledOnlyErrorRes, Runnable action) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject(getContext().getString(R.string.error_shell_unavailable));
            return;
        }
        activity.runOnUiThread(
            () -> {
                registerUpdateListener();
                registerAuthListener();
                if (!isBundledPage()) {
                    call.reject(getContext().getString(bundledOnlyErrorRes));
                    return;
                }
                action.run();
            }
        );
    }

    private void registerAuthListener() {
        MainActivity activity = shell();
        CustomTabsAuth controller = activity == null ? null : activity.customTabsAuth();
        if (controller == null) {
            clearAuthListener();
            return;
        }
        if (authController == controller && authEndedListener != null) return;
        clearAuthListener();
        authController = controller;
        authEndedListener = () -> {
            if (authController != controller) return;
            try {
                if (!isBundledPage()) return;
                notifyListeners("authEnded", new JSObject());
            } catch (RuntimeException ignored) {
                // Bridge may be tearing down.
            }
        };
        controller.setEndedListener(authEndedListener);
    }

    private void clearAuthListener() {
        if (authController != null && authEndedListener != null) {
            authController.setEndedListener(null);
        }
        authController = null;
        authEndedListener = null;
    }

    /**
     * Pushes native update state to the bundled pages so the chooser footer follows
     * a download, cancellation, or install without polling. The updater may not exist
     * when the plugin loads; the start callback and every plugin call retry.
     */
    private void registerUpdateListener() {
        MainActivity activity = shell();
        AppUpdater updater = activity == null ? null : activity.appUpdater();
        if (updater == null) {
            clearUpdateListener();
            return;
        }
        if (updateUpdater == updater && updateListener != null) return;
        clearUpdateListener();
        updateUpdater = updater;
        updateListener = () -> {
            if (updateUpdater != updater) return;
            try {
                if (!isBundledPage()) return;
                notifyListeners("updateChanged", updateState(updater));
            } catch (RuntimeException ignored) {
                // The bridge may be tearing down while a dialog closes.
            }
        };
        updater.setChangeListener(updateListener);
    }

    private void clearUpdateListener() {
        if (updateUpdater != null && updateListener != null) {
            updateUpdater.setChangeListener(null);
        }
        updateUpdater = null;
        updateListener = null;
    }

    private AppUpdater updater(PluginCall call) {
        MainActivity activity = shell();
        AppUpdater updater = activity == null ? null : activity.appUpdater();
        if (updater == null) {
            call.reject(getContext().getString(R.string.error_updater_unavailable));
        }
        return updater;
    }

    /**
     * Translates the pure-Java address and list constants into localized shell
     * messages without changing those callers' stable contract.
     */
    private String addressErrorMessage(IllegalArgumentException refused) {
        String message = refused == null ? null : refused.getMessage();
        if (SpaceAddress.EMPTY.equals(message)) {
            return getContext().getString(R.string.error_address_empty);
        }
        if (SpaceAddress.CREDENTIALS.equals(message)) {
            return getContext().getString(R.string.error_address_credentials);
        }
        if (SpaceAddress.SCHEME.equals(message)) {
            return getContext().getString(R.string.error_address_scheme);
        }
        if (SpaceAddress.HOST.equals(message)) {
            return getContext().getString(R.string.error_address_host);
        }
        if (SpaceList.HOSTNAME_CONFLICT.equals(message)) {
            return getContext().getString(R.string.error_hostname_conflict);
        }
        return getContext().getString(R.string.error_address_invalid);
    }

    private boolean isBundledPage() {
        String shown = getBridge().getWebView().getUrl();
        String local = getBridge().getLocalUrl();
        if (shown == null || local == null || !SpaceAddress.sameOrigin(shown, local)) return false;
        return UpdatePolicy.isBundledPagePath(Uri.parse(shown).getPath());
    }

    private JSObject updateState(AppUpdater updater) {
        String version = updater.availableVersion();
        JSObject result = new JSObject();
        result.put("currentVersion", updater.currentVersion());
        result.put("channel", updater.channel());
        result.put("status", updater.stateName());
        result.put("failure", updater.failureName());
        result.put("nightly", UpdatePolicy.isNightlyTrack(updater.currentVersion()));
        result.put("supported", updater.isSupported());
        result.put("availableVersion", version == null ? JSONObject.NULL : version);
        result.put("availableVersionCode", updater.availableVersionCode());
        result.put("size", updater.availableSize());
        result.put("cached", updater.isCached());
        result.put("receiveBeta", updater.receiveBeta());
        result.put("betaBuild", "beta".equals(updater.channel()));
        return result;
    }

    /**
     * The bundled pages are the only pages this WebView may show. A link on
     * them that leaves the app belongs to the system, never to the shell's
     * privileged bridge.
     */
    @Override
    public Boolean shouldOverrideLoad(Uri url) {
        String scheme = url.getScheme();
        if (scheme == null) return null;
        scheme = scheme.toLowerCase(Locale.ROOT);

        if (scheme.equals("http") || scheme.equals("https")) {
            if (isLocal(url)) return null;
            openExternal(url);
            return true;
        }

        switch (scheme) {
            case "about":
            case "data":
            case "blob":
            case "javascript":
                return null;
            default:
                // Non-web schemes never load in this WebView; openExternal
                // hands off only allowlisted schemes (mailto:, tel:) and
                // refuses intent:, file:, content:, neha:, market:, etc.
                openExternal(url);
                return true;
        }
    }

    private MainActivity shell() {
        return getActivity() instanceof MainActivity ? (MainActivity) getActivity() : null;
    }

    private static String label(String origin) {
        return SpaceAddress.labelOf(origin);
    }

    /** The saved name of a direct Space, else its hostname. */
    private static String label(String origin, SpaceList list) {
        String name = list.directName(origin);
        return name == null || name.isEmpty() ? SpaceAddress.labelOf(origin) : name;
    }

    private enum SingleOriginCheck {
        SINGLE_ORIGIN,
        SUBDOMAIN,
        UNKNOWN
    }

    private static final class FetchResult {
        final int status;
        final String body;
        final boolean networkError;

        FetchResult(int status, String body, boolean networkError) {
            this.status = status;
            this.body = body;
            this.networkError = networkError;
        }
    }

    /**
     * Confirms with {@code rootOrigin} over HTTPS that {@code spaceOrigin} is
     * an active Operator-configured custom Space domain on that deployment.
     */
    static boolean verifyCustomSpaceDomain(String rootOrigin, String spaceOrigin) {
        if (!SpaceBootstrap.isCustomSpaceOrigin(spaceOrigin, rootOrigin)) return false;
        String host = SpaceAddress.hostnameOf(spaceOrigin);
        if (host == null || host.isEmpty()) return false;
        String encoded;
        try {
            encoded = java.net.URLEncoder.encode(host, "UTF-8");
        } catch (java.io.UnsupportedEncodingException ignored) {
            return false;
        }
        HttpURLConnection connection = null;
        try {
            URL url = new URL(rootOrigin + Endpoints.Host.SPACE_DOMAIN + "?host=" + encoded);
            connection = (HttpURLConnection) url.openConnection();
            connection.setRequestMethod("GET");
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(CATALOG_TIMEOUT_MS);
            connection.setReadTimeout(CATALOG_TIMEOUT_MS);
            return connection.getResponseCode() == 204;
        } catch (IOException | RuntimeException ignored) {
            return false;
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    /** Discovers and validates a Space's address mode and optional root origin. */
    static SpaceBootstrap fetchBootstrap(String origin) {
        if (origin == null) return null;
        FetchResult result = fetchJson(origin, Endpoints.Space.SPACE_BOOTSTRAP);
        if (result.networkError || result.status < 200 || result.status >= 300 || result.body == null) {
            return null;
        }
        return bootstrapFrom(origin, result.body);
    }

    /**
     * The Space topology one successful bootstrap answer proves, including a
     * custom domain that the deployment root must confirm.
     */
    private static SpaceBootstrap bootstrapFrom(String origin, String body) {
        SpaceBootstrap direct = SpaceBootstrap.parse(origin, body);
        if (direct != null) return direct;
        String candidateRoot = SpaceBootstrap.extractCustomDomainRootCandidate(origin, body);
        if (candidateRoot != null && verifyCustomSpaceDomain(candidateRoot, origin)) {
            return SpaceBootstrap.of(origin, SpaceBootstrap.MODE_SUBDOMAIN, candidateRoot, true);
        }
        return null;
    }

    /**
     * What one typed address is: a deployment root, a Space, or neither yet.
     *
     * <p>Exactly one field is set, and an unreachable or refused address leaves
     * both null so the caller keeps the address rules' ordinary answer.
     */
    static final class AddressKind {

        final String deploymentRoot;
        final SpaceBootstrap space;

        AddressKind(String deploymentRoot, SpaceBootstrap space) {
            this.deploymentRoot = deploymentRoot;
            this.space = space;
        }
    }

    /**
     * Classifies a typed address by the answers only it can give.
     *
     * <p>A Space answers {@code /api/space/bootstrap}; a Subdomain deployment
     * root serves the Console instead and names itself as its own root. The
     * Space answer is asked first because it is the common case and settles the
     * question in one request. A SingleOrigin deployment answers a Space
     * bootstrap too, so its Console shares its one Space and stays a Space here.
     *
     * <p>An address that does not answer at all is not asked twice: both probes
     * would wait out the same timeout, so the caller reports the failure once.
     */
    static AddressKind classifyAddress(String origin) {
        if (origin == null) return null;
        FetchResult bootstrap = fetchJson(origin, Endpoints.Space.SPACE_BOOTSTRAP);
        if (bootstrap.networkError) return null;
        if (bootstrap.status >= 200 && bootstrap.status < 300 && bootstrap.body != null) {
            SpaceBootstrap space = bootstrapFrom(origin, bootstrap.body);
            if (space != null) return new AddressKind(null, space);
        }
        String deploymentRoot = fetchDeploymentRoot(origin);
        if (deploymentRoot != null) return new AddressKind(deploymentRoot, null);
        return null;
    }

    /**
     * The deployment root {@code origin} itself is, or {@code null} when it is
     * an ordinary Space or cannot be classified.
     *
     * <p>A deployment root answers {@code /api/host/config} (its Console's
     * public config) and names itself as the root of a Subdomain deployment.
     * A Space subdomain answers {@code /api/space/bootstrap} instead and is
     * never its own root, so a blocked or spoofed answer stays an ordinary
     * Space address.
     */
    static String fetchDeploymentRoot(String origin) {
        if (origin == null) return null;
        FetchResult result = fetchJson(origin, Endpoints.Host.CONFIG);
        if (result.networkError || result.status < 200 || result.status >= 300 || result.body == null) {
            return null;
        }
        return SpaceBootstrap.deploymentRoot(origin, result.body);
    }

    /**
     * Refreshes every verified deployment catalog in the background with the
     * Host Session cookie Android's cookie jar already holds.
     *
     * <p>Called after a Hosted sign-in completes so the next Your Spaces view
     * already names the Account's Spaces; returning to the chooser also runs
     * the chooser's own refresh.
     */
    static void syncCatalogInBackground(Context context) {
        if (context == null) return;
        final Context app = context.getApplicationContext() == null
            ? context
            : context.getApplicationContext();
        long now = System.currentTimeMillis();
        long last = LAST_BACKGROUND_CATALOG.get();
        if (now - last < BACKGROUND_CATALOG_INTERVAL_MS) return;
        if (!LAST_BACKGROUND_CATALOG.compareAndSet(last, now)) return;
        new Thread(
            () -> {
                try {
                    syncCatalogWithNetwork(new SpaceStore(app));
                } catch (RuntimeException ignored) {
                    // Catalog sync is best effort; the saved list stays usable.
                }
            },
            "neha-catalog-sync"
        ).start();
    }

    static boolean syncCatalogWithNetwork(SpaceStore store) {
        List<String> roots = store.catalogRoots();
        boolean changed = false;
        for (String root : roots) {
            String allCookies;
            try {
                allCookies = CookieManager.getInstance().getCookie(root);
            } catch (RuntimeException ignored) {
                continue;
            }
            // Only a Host Session (SingleOrigin or the deployment root's
            // console session) may read the catalog; a signed-out device stays
            // silent.
            String hostCookies = SpaceBootstrap.hostCookies(allCookies);
            if (hostCookies == null) continue;
            FetchResult result = fetchCatalog(root, hostCookies);
            if (
                result.networkError
                    || result.status < 200
                    || result.status >= 300
                    || result.body == null
            ) {
                continue;
            }
            try {
                if (store.mergeCatalog(root, result.body)) changed = true;
            } catch (RuntimeException ignored) {
                // A malformed catalog leaves the saved list untouched.
            }
        }
        return changed;
    }

    private static FetchResult fetchCatalog(String origin, String cookieHeader) {
        HttpURLConnection connection = null;
        try {
            URL url = new URL(origin + Endpoints.Host.SPACES);
            connection = (HttpURLConnection) url.openConnection();
            connection.setRequestMethod("GET");
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(CATALOG_TIMEOUT_MS);
            connection.setReadTimeout(CATALOG_TIMEOUT_MS);
            connection.setRequestProperty("Accept", "application/json");
            connection.setRequestProperty("Cookie", cookieHeader);
            int status = connection.getResponseCode();
            if (status < 200 || status >= 300) {
                return new FetchResult(status, null, false);
            }
            try (InputStream input = connection.getInputStream()) {
                String body = readBounded(input, MAX_CATALOG_BYTES);
                return new FetchResult(status, body, false);
            }
        } catch (IOException | RuntimeException ignored) {
            return new FetchResult(-1, null, true);
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    /** Best-effort desktop-equivalent sign-out; local removal always follows. */
    private static boolean signOut(String origin, String savedAddressMode) {
        String allCookies;
        try {
            allCookies = CookieManager.getInstance().getCookie(origin);
        } catch (RuntimeException ignored) {
            // A missing or unreadable jar must not prevent local removal.
            return false;
        }

        String spaceCookieHeader = SpaceBootstrap.spaceCookies(allCookies);
        if (spaceCookieHeader != null) {
            boolean confirmed = postLogout(origin, Endpoints.Space.LOGOUT_SPACE, spaceCookieHeader);
            expireCookies(origin, spaceCookieHeader, false);
            return confirmed;
        }

        String hostCookieHeader = SpaceBootstrap.hostCookies(allCookies);
        if (hostCookieHeader == null) return true;

        SingleOriginCheck mode = confirmSingleOriginForSignOut(origin, savedAddressMode);
        if (mode == SingleOriginCheck.SINGLE_ORIGIN) {
            boolean confirmed = postLogout(origin, Endpoints.Host.LOGOUT, hostCookieHeader);
            expireCookies(origin, hostCookieHeader, true);
            return confirmed;
        }
        if (mode == SingleOriginCheck.SUBDOMAIN) {
            // Never touch the deployment root's neha_host cookie for a Subdomain Space.
            return true;
        }
        return false;
    }

    private static SingleOriginCheck confirmSingleOriginForSignOut(
        String origin,
        String savedAddressMode
    ) {
        FetchResult bootstrap = fetchJson(origin, Endpoints.Space.SPACE_BOOTSTRAP);
        if (bootstrap.networkError) {
            return SpaceBootstrap.MODE_SINGLE_ORIGIN.equals(savedAddressMode)
                ? SingleOriginCheck.SINGLE_ORIGIN
                : SingleOriginCheck.UNKNOWN;
        }
        if (bootstrap.status >= 200 && bootstrap.status < 300) {
            return classifyBootstrap(origin, bootstrap.body);
        }
        if (bootstrap.status == 404 || bootstrap.status == 503) {
            FetchResult config = fetchJson(origin, Endpoints.Host.CONFIG);
            if (config.networkError || config.status == 503) {
                return SpaceBootstrap.MODE_SINGLE_ORIGIN.equals(savedAddressMode)
                    ? SingleOriginCheck.SINGLE_ORIGIN
                    : SingleOriginCheck.UNKNOWN;
            }
            if (config.status >= 200 && config.status < 300) {
                return classifyBootstrap(origin, config.body);
            }
            if (config.status == 404 && SpaceBootstrap.MODE_SUBDOMAIN.equals(savedAddressMode)) {
                return SingleOriginCheck.SUBDOMAIN;
            }
        }
        return SingleOriginCheck.UNKNOWN;
    }

    private static SingleOriginCheck classifyBootstrap(String origin, String body) {
        if (body == null) return SingleOriginCheck.UNKNOWN;
        SpaceBootstrap parsed = SpaceBootstrap.parse(origin, body);
        if (parsed == null) return SingleOriginCheck.UNKNOWN;
        return parsed.isSingleOrigin()
            ? SingleOriginCheck.SINGLE_ORIGIN
            : SingleOriginCheck.SUBDOMAIN;
    }

    private static FetchResult fetchJson(String origin, String path) {
        HttpURLConnection connection = null;
        try {
            URL url = new URL(origin + path);
            connection = (HttpURLConnection) url.openConnection();
            connection.setRequestMethod("GET");
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(NETWORK_TIMEOUT_MS);
            connection.setReadTimeout(NETWORK_TIMEOUT_MS);
            connection.setRequestProperty("Accept", "application/json");
            int status = connection.getResponseCode();
            if (status < 200 || status >= 300) {
                return new FetchResult(status, null, false);
            }
            try (InputStream input = connection.getInputStream()) {
                String body = readBounded(input, MAX_BOOTSTRAP_BYTES);
                return new FetchResult(status, body, false);
            }
        } catch (IOException | RuntimeException ignored) {
            return new FetchResult(-1, null, true);
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    private static String readBounded(InputStream input, int maxBytes) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[4096];
        int total = 0;
        int read;
        while ((read = input.read(buffer)) != -1) {
            total += read;
            if (total > maxBytes) return null;
            out.write(buffer, 0, read);
        }
        return new String(out.toByteArray(), StandardCharsets.UTF_8);
    }

    private static boolean postLogout(String origin, String path, String cookieHeader) {
        HttpURLConnection connection = null;
        try {
            byte[] body = "{}".getBytes(StandardCharsets.UTF_8);
            URL url = new URL(origin + path);
            connection = (HttpURLConnection) url.openConnection();
            connection.setRequestMethod("POST");
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(NETWORK_TIMEOUT_MS);
            connection.setReadTimeout(NETWORK_TIMEOUT_MS);
            connection.setRequestProperty("Cookie", cookieHeader);
            connection.setRequestProperty("Origin", origin);
            connection.setRequestProperty("Accept", "application/json");
            connection.setRequestProperty("Content-Type", "application/json");
            connection.setDoOutput(true);
            connection.setFixedLengthStreamingMode(body.length);
            try (OutputStream output = connection.getOutputStream()) {
                output.write(body);
            }
            int status = connection.getResponseCode();
            return (status >= 200 && status < 300) || status == 401;
        } catch (IOException | RuntimeException ignored) {
            // Offline or refused Spaces are still removed from this device.
            return false;
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    private static void expireCookies(String origin, String cookieHeader, boolean hostCookies) {
        if (cookieHeader == null || cookieHeader.isEmpty()) return;
        try {
            CookieManager cookies = CookieManager.getInstance();
            for (String part : cookieHeader.split(";")) {
                int equals = part.indexOf('=');
                if (equals <= 0) continue;
                String name = part.substring(0, equals).trim();
                boolean allowed = hostCookies
                    ? SpaceBootstrap.isHostCookieName(name)
                    : SpaceBootstrap.isSpaceCookieName(name);
                if (!allowed) continue;
                String expired = SpaceBootstrap.expireCookieHeader(origin, name);
                if (expired != null) cookies.setCookie(origin, expired);
            }
            cookies.flush();
        } catch (RuntimeException ignored) {
            // Cookie eviction is best-effort too.
        }
    }

    private boolean isLocal(Uri url) {
        return SpaceAddress.sameOrigin(url.toString(), getBridge().getLocalUrl());
    }

    private void openExternal(Uri url) {
        MainActivity activity = shell();
        if (activity != null) {
            activity.openExternal(url);
            return;
        }
        if (url == null || !ExternalUriPolicy.isAllowed(url.toString())) {
            return;
        }
        Activity host = getActivity();
        if (host == null) return;
        Intent intent = new Intent(Intent.ACTION_VIEW, url);
        intent.addCategory(Intent.CATEGORY_BROWSABLE);
        intent.setComponent(null);
        intent.setSelector(null);
        try {
            host.startActivity(intent);
        } catch (ActivityNotFoundException | SecurityException ignored) {
            // No app accepts the address; staying put is the safe answer.
        }
    }
}
