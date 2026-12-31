package ai.neha.android;

import android.graphics.Bitmap;
import android.net.Uri;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import java.util.Locale;

/**
 * The browser boundary for the deployment root overlay.
 *
 * <p>A Subdomain Space keeps its Space WebView strictly locked to the Space's
 * own origin. Sign-in, Your Spaces, Account, and invitation pages on the
 * validated deployment root run in this separate overlay WebView without
 * Capacitor's bridge, sharing Android's CookieManager. The overlay stays on its
 * root origin or hands off once to a direct subdomain Space via
 * {@code /__auth?code=…}; every other origin belongs to the system browser.
 */
final class RootWebViewClient extends WebViewClient {

    private final MainActivity activity;
    private final String rootOrigin;
    private boolean handoffConsumed;

    RootWebViewClient(MainActivity activity, String rootOrigin) {
        this.activity = activity;
        this.rootOrigin = rootOrigin;
    }

    @Override
    public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
        if (!activity.isRoot(view) || handoffConsumed) return true;
        Uri url = request.getUrl();
        String target = url.toString();
        String scheme = lower(url.getScheme());
        if (!request.isForMainFrame()) {
            if ((scheme.equals("http") || scheme.equals("https"))
                && SpaceBootstrap.isRootOriginUrl(rootOrigin, target)) {
                return false;
            }
            return !scheme.equals("about");
        }
        if (scheme.equals("http") || scheme.equals("https")) {
            SpaceBootstrap.Handoff handoff = SpaceBootstrap.parseSpaceHandoff(
                rootOrigin,
                target,
                activity.knownCustomOrigins(rootOrigin)
            );
            if (handoff != null) {
                handoffConsumed = true;
                activity.openRootHandoff(rootOrigin, handoff);
                return true;
            }
            SpaceBootstrap.Handoff customCandidate =
                SpaceBootstrap.parseCustomHandoffCandidate(rootOrigin, target);
            if (customCandidate != null) {
                handoffConsumed = true;
                activity.verifyAndOpenCustomRootHandoff(rootOrigin, customCandidate, url);
                return true;
            }
            if (SpaceBootstrap.isRootOriginUrl(rootOrigin, target)) {
                String provider = OidcHandoff.extractOAuthStartProvider(rootOrigin, target);
                if (provider != null) {
                    activity.startCustomTabsOAuth(rootOrigin, provider, null, true);
                    return true;
                }
                return false;
            }
            activity.openExternal(url);
            return true;
        }
        if (scheme.equals("about")) return false;
        activity.openExternal(url);
        return true;
    }

    @Override
    public void onPageStarted(WebView view, String url, Bitmap favicon) {
        if (!activity.isRoot(view) || handoffConsumed || url == null) return;
        Uri uri = Uri.parse(url);
        String scheme = lower(uri.getScheme());
        if (!scheme.equals("http") && !scheme.equals("https")) return;
        SpaceBootstrap.Handoff handoff = SpaceBootstrap.parseSpaceHandoff(
            rootOrigin,
            url,
            activity.knownCustomOrigins(rootOrigin)
        );
        if (handoff != null) {
            handoffConsumed = true;
            view.stopLoading();
            activity.openRootHandoff(rootOrigin, handoff);
            return;
        }
        SpaceBootstrap.Handoff customCandidate =
            SpaceBootstrap.parseCustomHandoffCandidate(rootOrigin, url);
        if (customCandidate != null) {
            handoffConsumed = true;
            view.stopLoading();
            activity.verifyAndOpenCustomRootHandoff(rootOrigin, customCandidate, uri);
            return;
        }
        if (!SpaceBootstrap.isRootOriginUrl(rootOrigin, url)) {
            view.stopLoading();
            activity.openExternal(uri);
            if (view.canGoBack()) {
                view.goBack();
            } else {
                activity.closeRootWindow(view);
            }
        }
    }

    @Override
    public void onPageFinished(WebView view, String url) {
        super.onPageFinished(view, url);
        activity.onOverlayPageFinished(view);
    }

    private static String lower(String value) {
        return value == null ? "" : value.toLowerCase(Locale.ROOT);
    }
}
