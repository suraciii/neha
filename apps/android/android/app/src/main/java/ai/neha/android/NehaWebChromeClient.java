package ai.neha.android;

import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.os.Message;
import android.view.ViewGroup;
import android.view.ViewParent;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;
import com.getcapacitor.Bridge;
import com.getcapacitor.BridgeWebChromeClient;

/**
 * Capacitor's chrome client, plus the one window the shell has to answer for.
 *
 * <p>The browser client is served by the Space, so it may open a link in a new
 * window: a package's homepage, or a provider's sign-in page. An Android
 * WebView has no second window unless the app makes one. This handler gives the
 * new window a temporary WebView, keeps a same-origin address in the app, and
 * sends every other address to the system browser, the same boundary the
 * desktop shell draws.
 */
class NehaWebChromeClient extends BridgeWebChromeClient {

    private final Bridge bridge;
    private WebView popup;

    NehaWebChromeClient(Bridge bridge) {
        super(bridge);
        this.bridge = bridge;
    }

    @Override
    public boolean onCreateWindow(
        WebView view,
        boolean isDialog,
        boolean isUserGesture,
        Message resultMsg
    ) {
        closePopup();
        WebView popup = new WebView(view.getContext());
        popup.getSettings().setJavaScriptEnabled(true);
        popup.setWebViewClient(
            new WebViewClient() {
                @Override
                public boolean shouldOverrideUrlLoading(WebView ignored, WebResourceRequest request) {
                    Uri url = request.getUrl();
                    String scheme = url.getScheme() == null ? "" : url.getScheme();
                    if (scheme.equals("about")) return false;
                    if ((scheme.equals("http") || scheme.equals("https")) && isSpaceAddress(url)) {
                        bridge.getWebView().loadUrl(url.toString());
                    } else {
                        openExternal(url);
                    }
                    closePopup();
                    return true;
                }

            }
        );

        ViewGroup root = view.getRootView().findViewById(android.R.id.content);
        if (root == null) return false;
        this.popup = popup;
        root.addView(popup, new FrameLayout.LayoutParams(1, 1));

        WebView.WebViewTransport transport = (WebView.WebViewTransport) resultMsg.obj;
        transport.setWebView(popup);
        resultMsg.sendToTarget();
        return true;
    }

    private boolean isSpaceAddress(Uri url) {
        String origin = new SpaceStore(bridge.getContext()).origin();
        return origin != null && SpaceAddress.sameOrigin(url.toString(), origin);
    }

    @Override
    public void onCloseWindow(WebView window) {
        super.onCloseWindow(window);
        if (window == popup) closePopup();
    }

    private void closePopup() {
        WebView view = popup;
        popup = null;
        if (view == null) return;
        ViewParent parent = view.getParent();
        if (parent instanceof ViewGroup) {
            ((ViewGroup) parent).removeView(view);
        }
        view.destroy();
    }

    private void openExternal(Uri url) {
        try {
            bridge.getActivity().startActivity(new Intent(Intent.ACTION_VIEW, url));
        } catch (ActivityNotFoundException | SecurityException ignored) {
            // No app accepts the address; staying put is the safe answer.
        }
    }
}
