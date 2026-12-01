package ai.neha.android;

import android.graphics.Bitmap;
import android.net.Uri;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import java.util.Locale;

/**
 * The browser boundary for the Space's own page.
 *
 * <p>The page is loaded in a plain WebView, without Capacitor's bridge, so the
 * Space can use its own client and session but cannot reach the shell's native
 * operations. A navigation outside the saved Space belongs to the system.
 */
final class SpaceWebViewClient extends WebViewClient {

    private final MainActivity activity;

    SpaceWebViewClient(MainActivity activity) {
        this.activity = activity;
    }

    @Override
    public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
        Uri url = request.getUrl();
        String scheme = lower(url.getScheme());
        if (scheme.equals("http") || scheme.equals("https")) {
            if (activity.isSpaceAddress(url.toString())) return false;
            activity.openExternal(url);
            return true;
        }
        if (scheme.equals("about")) return false;
        activity.openExternal(url);
        return true;
    }

    @Override
    public void onPageStarted(WebView view, String url, Bitmap favicon) {
        if (url == null) return;
        Uri uri = Uri.parse(url);
        String scheme = lower(uri.getScheme());
        if ((scheme.equals("http") || scheme.equals("https")) && !activity.isSpaceAddress(url)) {
            // Android does not deliver a main-frame POST to
            // shouldOverrideUrlLoading. Stop the page before its content can
            // replace the client, hand the address to the system, and put the
            // last Space page back. The remote WebView has no native bridge,
            // so a POST the WebView already sent cannot reach shell operations.
            view.stopLoading();
            activity.openExternal(uri);
            activity.restoreSpace(view);
            return;
        }
        activity.onSpacePageStarted(url);
    }

    @Override
    public void onPageFinished(WebView view, String url) {
        activity.onSpacePageFinished(url);
    }

    @Override
    public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
        if (request.isForMainFrame()) activity.showError();
    }

    private static String lower(String value) {
        return value == null ? "" : value.toLowerCase(Locale.ROOT);
    }
}
