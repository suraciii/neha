package ai.neha.android;

import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import java.util.Locale;

/**
 * The shell half of Neha's Android app.
 *
 * <p>This plugin is available only to the bundled address and error pages. The
 * Space's own page runs in a separate WebView without this bridge: the Space is
 * user-supplied, so it may use its own client but never the shell's native
 * operations.
 */
@CapacitorPlugin(name = "NehaSpace")
public class NehaSpacePlugin extends Plugin {

    private SpaceStore store;

    @Override
    public void load() {
        store = new SpaceStore(getContext());
    }

    @PluginMethod
    public void state(PluginCall call) {
        JSObject result = new JSObject();
        result.put("origin", store.origin());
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
        store.saveOrigin(address.origin());
        call.resolve();
        activity.openSpace(address.page());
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

    private boolean isLocal(Uri url) {
        Uri local = Uri.parse(getBridge().getLocalUrl());
        String host = url.getHost();
        return host != null
            && url.getScheme() != null
            && local.getScheme() != null
            && url.getScheme().equalsIgnoreCase(local.getScheme())
            && local.getHost() != null
            && host.equalsIgnoreCase(local.getHost());
    }

    private void openExternal(Uri url) {
        try {
            getActivity().startActivity(new Intent(Intent.ACTION_VIEW, url));
        } catch (ActivityNotFoundException | SecurityException ignored) {
            // No app accepts the address; staying put is the safe answer.
        }
    }
}
