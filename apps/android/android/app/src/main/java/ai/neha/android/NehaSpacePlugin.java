package ai.neha.android;

import android.Manifest;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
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
import java.io.IOException;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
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
    permissions = { @Permission(alias = "camera", strings = { Manifest.permission.CAMERA }) }
)
public class NehaSpacePlugin extends Plugin {

    private static final int SIGNOUT_TIMEOUT_MS = 5000;
    private static final String CAMERA_PERMISSION_DENIED = "CAMERA_PERMISSION_DENIED";
    private static final String CAMERA_PERMISSION_MESSAGE =
        "Camera access is needed to scan a QR code. You can still type the address.";

    private SpaceStore store;
    private AppUpdater updateUpdater;
    private Runnable updateListener;

    @Override
    public void load() {
        store = new SpaceStore(getContext());
        registerUpdateListener();
    }

    @Override
    protected void handleOnStart() {
        super.handleOnStart();
        registerUpdateListener();
    }

    @Override
    protected void handleOnDestroy() {
        clearUpdateListener();
        super.handleOnDestroy();
    }

    @PluginMethod
    public void state(PluginCall call) {
        SpaceList list = store.spaces();
        JSArray spaces = new JSArray();
        for (String origin : list.origins()) {
            JSObject space = new JSObject();
            space.put("origin", origin);
            space.put("label", label(origin));
            space.put("active", origin.equals(list.activeOrigin()));
            spaces.put(space);
        }
        JSObject result = new JSObject();
        Object active = list.activeOrigin();
        result.put("origin", active == null ? JSONObject.NULL : active);
        result.put("spaces", spaces);
        result.put("active", active == null ? JSONObject.NULL : active);
        result.put("limit", SpaceList.MAX_SPACES);
        call.resolve(result);
    }

    @PluginMethod
    public void connect(PluginCall call) {
        SpaceAddress address;
        try {
            address = SpaceAddress.parse(call.getString("address"));
        } catch (IllegalArgumentException refused) {
            call.reject(refused.getMessage());
            return;
        }
        MainActivity activity = shell();
        if (activity == null) {
            call.reject("The Android shell is not available.");
            return;
        }
        try {
            if (!store.add(address.origin())) {
                call.reject("You can save up to 20 Spaces. Remove one before adding another.");
                return;
            }
        } catch (IllegalArgumentException refused) {
            call.reject(refused.getMessage());
            return;
        }
        call.resolve();
        activity.openSpace(address.page());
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
            call.reject("The Android shell is not available.");
            return;
        }
        // The bridge exists only in the chooser WebView, and the local URL check
        // keeps the activity result away from any page that is not bundled.
        activity.runOnUiThread(
            () -> {
                if (!isBundledPage()) {
                    call.reject("Scanning is available only in the Neha app.");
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
        call.reject(CAMERA_PERMISSION_MESSAGE, CAMERA_PERMISSION_DENIED);
    }

    private void launchScanner(PluginCall call) {
        startActivityForResult(call, new Intent(getContext(), ScanActivity.class), "scanResult");
    }

    @ActivityCallback
    private void scanResult(PluginCall call, ActivityResult result) {
        if (call == null) return;
        if (result.getResultCode() != android.app.Activity.RESULT_OK) {
            JSObject cancelled = new JSObject();
            cancelled.put("cancelled", true);
            call.resolve(cancelled);
            return;
        }
        Intent data = result.getData();
        String value = data == null ? null : data.getStringExtra(ScanActivity.EXTRA_SCANNED_TEXT);
        if (value == null || value.trim().isEmpty()) {
            call.reject("That QR code did not contain a Space address.");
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
            call.reject("The Android shell is not available.");
            return;
        }
        String origin;
        try {
            origin = SpaceAddress.parse(call.getString("origin")).origin();
        } catch (IllegalArgumentException refused) {
            call.reject(refused.getMessage());
            return;
        }
        String saved = store.switchTo(origin);
        if (saved == null) {
            call.reject("That Space is not saved on this device.");
            return;
        }
        call.resolve();
        activity.openSpace(saved + "/");
    }

    @PluginMethod
    public void forget(PluginCall call) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject("The Android shell is not available.");
            return;
        }
        String origin;
        try {
            origin = SpaceAddress.parse(call.getString("origin")).origin();
        } catch (IllegalArgumentException refused) {
            call.reject(refused.getMessage());
            return;
        }
        String saved = store.savedOrigin(origin);
        if (saved == null) {
            call.reject("That Space is not saved on this device.");
            return;
        }
        call.setKeepAlive(true);
        new Thread(
            () -> {
                boolean logoutConfirmed = signOut(saved);
                MainActivity current = shell();
                if (current == null) {
                    call.reject("The Android shell is not available.");
                    return;
                }
                current.runOnUiThread(
                    () -> {
                        SpaceList list = store.spaces();
                        String active = list.activeOrigin();
                        boolean removedActive = saved.equals(active);
                        if (!store.forget(saved)) {
                            call.reject("That Space is not saved on this device.");
                            return;
                        }
                        JSObject result = new JSObject();
                        result.put("logoutConfirmed", logoutConfirmed);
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

    @PluginMethod
    public void retry(PluginCall call) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject("The Android shell is not available.");
            return;
        }
        call.resolve();
        activity.retrySpace();
    }

    @PluginMethod
    public void choose(PluginCall call) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject("The Android shell is not available.");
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
                    call.reject("enabled must be true or false.");
                    return;
                }
                updater.setReceiveBeta(enabled.booleanValue());
                call.resolve(updateState(updater));
            }
        );
    }

    private void onBundledPage(PluginCall call, Runnable action) {
        MainActivity activity = shell();
        if (activity == null) {
            call.reject("The Android shell is not available.");
            return;
        }
        activity.runOnUiThread(
            () -> {
                registerUpdateListener();
                if (!isBundledPage()) {
                    call.reject("Updates are available only in the Neha app.");
                    return;
                }
                action.run();
            }
        );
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
        if (updater == null) call.reject("The Android updater is not available.");
        return updater;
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
                // mailto:, tel:, market:, intent: and every other scheme belong
                // to the system, not to this WebView.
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

    /** Best-effort desktop-equivalent sign-out; local removal always follows. */
    private static boolean signOut(String origin) {
        String cookieHeader = null;
        try {
            cookieHeader = spaceCookies(CookieManager.getInstance().getCookie(origin));
        } catch (RuntimeException ignored) {
            // A missing or unreadable jar must not prevent local removal.
            return false;
        }
        if (cookieHeader == null || cookieHeader.isEmpty()) return true;

        boolean confirmed = false;
        HttpURLConnection connection = null;
        try {
            byte[] body = "{}".getBytes(StandardCharsets.UTF_8);
            URL url = new URL(origin + "/api/logout/space");
            connection = (HttpURLConnection) url.openConnection();
            connection.setRequestMethod("POST");
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(SIGNOUT_TIMEOUT_MS);
            connection.setReadTimeout(SIGNOUT_TIMEOUT_MS);
            connection.setRequestProperty("Cookie", cookieHeader);
            connection.setRequestProperty("Accept", "application/json");
            connection.setRequestProperty("Content-Type", "application/json");
            connection.setDoOutput(true);
            connection.setFixedLengthStreamingMode(body.length);
            try (OutputStream output = connection.getOutputStream()) {
                output.write(body);
            }
            int status = connection.getResponseCode();
            confirmed = (status >= 200 && status < 300) || status == 401;
        } catch (IOException | RuntimeException ignored) {
            // Offline or refused Spaces are still removed from this device.
        } finally {
            if (connection != null) connection.disconnect();
        }
        expireCookies(origin, cookieHeader);
        return confirmed;
    }

    /** Only the Space's own credentials; the deployment root cookie stays. */
    private static String spaceCookies(String header) {
        if (header == null || header.isEmpty()) return null;
        StringBuilder kept = new StringBuilder();
        for (String part : header.split(";")) {
            int equals = part.indexOf('=');
            if (equals <= 0) continue;
            String name = part.substring(0, equals).trim();
            if (!isSpaceCookieName(name)) continue;
            if (kept.length() > 0) kept.append("; ");
            kept.append(part.trim());
        }
        return kept.length() == 0 ? null : kept.toString();
    }

    private static boolean isSpaceCookieName(String name) {
        return name.startsWith("neha_session_")
            || name.startsWith("neha_space_")
            || name.startsWith("__Host-neha_space_");
    }

    private static void expireCookies(String origin, String cookieHeader) {
        if (cookieHeader == null || cookieHeader.isEmpty()) return;
        try {
            CookieManager cookies = CookieManager.getInstance();
            String secure = origin.startsWith("https://") ? "; Secure" : "";
            for (String part : cookieHeader.split(";")) {
                int equals = part.indexOf('=');
                if (equals <= 0) continue;
                String name = part.substring(0, equals).trim();
                if (!isSpaceCookieName(name)) continue;
                cookies.setCookie(origin, name + "=; Max-Age=0; Path=/" + secure);
            }
        } catch (RuntimeException ignored) {
            // Cookie eviction is best-effort too.
        }
    }

    private boolean isLocal(Uri url) {
        return SpaceAddress.sameOrigin(url.toString(), getBridge().getLocalUrl());
    }

    private void openExternal(Uri url) {
        try {
            getActivity().startActivity(new Intent(Intent.ACTION_VIEW, url));
        } catch (ActivityNotFoundException | SecurityException ignored) {
            // No app accepts the address; staying put is the safe answer.
        }
    }
}
