package ai.neha.android;

import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.webkit.WebView;
import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.WebViewListener;
import com.getcapacitor.annotation.CapacitorPlugin;
import java.util.Locale;

/**
 * The shell half of Neha's Android app.
 *
 * <p>The browser client is served by the Space, so the shell never bundles or
 * proxies it: it loads the Space's own origin, which keeps the session in the
 * Space's HttpOnly cookie and the invitation secret in the page's fragment.
 * This plugin owns the saved Space, the pages the app may show, and what a link
 * outside that Space does.
 */
@CapacitorPlugin(name = "NehaSpace")
public class NehaSpacePlugin extends Plugin {

    private SpaceStore store;
    /** The page the previous load asked for, for the error page's Try again. */
    private String lastRequested;

    @Override
    public void load() {
        store = new SpaceStore(getContext());
        getBridge().addWebViewListener(
            new WebViewListener() {
                @Override
                public void onPageLoaded(WebView webView) {
                    settle(webView.getUrl());
                }
            }
        );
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
        store.saveOrigin(address.origin());
        call.resolve();
        open(address.page());
    }

    @PluginMethod
    public void retry(PluginCall call) {
        String target = lastRequested != null ? lastRequested : store.origin();
        call.resolve();
        if (target == null) {
            openChooser();
        } else {
            open(target);
        }
    }

    @PluginMethod
    public void choose(PluginCall call) {
        call.resolve();
        openChooser();
    }

    /**
     * Keeps the app on the Space it was opened for. Every other http(s) address
     * leaves for the system browser, the same boundary the desktop shell draws,
     * so a link in a Message cannot replace the client with another site.
     */
    @Override
    public Boolean shouldOverrideLoad(Uri url) {
        String scheme = url.getScheme();
        if (scheme == null) return null;
        scheme = scheme.toLowerCase(Locale.ROOT);

        if (scheme.equals("http") || scheme.equals("https")) {
            if (isLocal(url)) return null;
            String origin = store.origin();
            if (
                origin != null &&
                (SpaceAddress.sameOrigin(url.toString(), origin) ||
                    SpaceAddress.canonicalLocalRedirect(origin, url.toString()))
            ) {
                return null;
            }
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

    private void open(String url) {
        lastRequested = url;
        load(url);
    }

    private void load(String url) {
        WebView webView = getBridge().getWebView();
        if (webView == null) return;
        getBridge().executeOnMainThread(() -> webView.loadUrl(url));
    }

    private void openChooser() {
        lastRequested = null;
        load(getBridge().getLocalUrl() + "/index.html?choose=1");
    }

    /**
     * Remembers the host a Space actually settled on. Besides the same origin,
     * the one exception is a loopback Space's redirect to its canonical
     * {@code neha-<hash>.localhost} name, which the desktop shell also accepts.
     */
    private void settle(String shownUrl) {
        if (shownUrl == null || store == null) return;
        String origin = store.origin();
        if (origin == null) return;
        if (SpaceAddress.sameOrigin(shownUrl, origin)) {
            lastRequested = origin;
            return;
        }
        if (SpaceAddress.canonicalLocalRedirect(origin, shownUrl)) {
            String canonical = SpaceAddress.originOf(shownUrl);
            if (canonical != null) {
                store.saveOrigin(canonical);
                lastRequested = canonical;
            }
        }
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
