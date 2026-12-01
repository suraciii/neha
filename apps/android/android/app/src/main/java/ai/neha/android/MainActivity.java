package ai.neha.android;

import android.Manifest;
import android.app.DownloadManager;
import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.webkit.CookieManager;
import android.webkit.URLUtil;
import android.webkit.WebView;
import android.widget.Toast;
import androidx.activity.OnBackPressedCallback;
import androidx.annotation.NonNull;
import androidx.core.content.ContextCompat;
import com.getcapacitor.BridgeActivity;
import java.util.Locale;

/**
 * The activity around the Space page.
 *
 * <p>It owns the two things the page cannot: Android's Back action and file
 * downloads. Everything else, including the sign-in and the record, stays in
 * the Space the WebView loads.
 */
public class MainActivity extends BridgeActivity {

    private static final int DOWNLOAD_PERMISSION = 7001;

    private String pendingDownloadUrl;
    private String pendingDownloadUserAgent;
    private String pendingDownloadContentDisposition;
    private String pendingDownloadMimeType;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        if ((getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
            // A debug build exposes its WebView to Chrome so the shell can be
            // inspected while developing; a release build never does.
            WebView.setWebContentsDebuggingEnabled(true);
        }
        registerPlugin(NehaSpacePlugin.class);
        super.onCreate(savedInstanceState);
        configureWebView();
        watchBack();
    }

    @Override
    public void onPause() {
        super.onPause();
        // Android may stop the process while the app is in the background; the
        // session cookie must survive that.
        CookieManager.getInstance().flush();
    }

    private void configureWebView() {
        WebView webView = getBridge().getWebView();
        if (webView == null) return;

        CookieManager cookies = CookieManager.getInstance();
        cookies.setAcceptCookie(true);
        cookies.setAcceptThirdPartyCookies(webView, false);

        webView.setWebChromeClient(new NehaWebChromeClient(getBridge()));
        webView.setDownloadListener(this::download);
    }

    private void watchBack() {
        getOnBackPressedDispatcher().addCallback(
            this,
            new OnBackPressedCallback(true) {
                @Override
                public void handleOnBackPressed() {
                    WebView webView = getBridge() != null ? getBridge().getWebView() : null;
                    if (webView == null) {
                        finish();
                        return;
                    }
                    String shown = webView.getUrl();
                    String local = getBridge().getLocalUrl();
                    if (isLocalPage(shown, local, "/error.html")) {
                        // The failed Space must not become the Back destination;
                        // leave for the address chooser instead.
                        webView.loadUrl(local + "/index.html?choose=1");
                        return;
                    }
                    if (isLocalPage(shown, local, "/index.html")) {
                        finish();
                        return;
                    }
                    // The client keeps its phone routes as history state, not as
                    // URL changes, so ask it whether a Chat or surface is open
                    // before deciding what Back means.
                    webView.evaluateJavascript(
                        "(function(){try{var s=history.state||null;" +
                        "return s===null||(s.chat==null&&s.bot==null&&s.section==null&&!s.settings&&!s.search);}" +
                        "catch(e){return true;}})()",
                        value -> {
                            if (!"true".equals(value) && webView.canGoBack()) {
                                webView.goBack();
                                return;
                            }
                            // The Space's own first page is the shell's
                            // boundary: Back there opens the address screen
                            // (the Space switcher), and Back there leaves.
                            if (new SpaceStore(MainActivity.this).origin() != null) {
                                webView.loadUrl(local + "/index.html?choose=1");
                            } else {
                                finish();
                            }
                        }
                    );
                }
            }
        );
    }

    private boolean isLocalPage(String shown, String local, String path) {
        if (shown == null || local == null) return false;
        Uri page = Uri.parse(shown);
        Uri base = Uri.parse(local);
        return path.equals(page.getPath())
            && page.getScheme() != null
            && page.getScheme().equalsIgnoreCase(base.getScheme())
            && page.getHost() != null
            && base.getHost() != null
            && page.getHost().equalsIgnoreCase(base.getHost());
    }

    /**
     * Downloads stay in Android's DownloadManager, not in the WebView, so the
     * file lands in Downloads and the notification belongs to the system. The
     * request carries the Space's cookie because the URL is same-origin with
     * the page and the endpoint expects the signed-in session.
     */
    private void download(
        String url,
        String userAgent,
        String contentDisposition,
        String mimeType,
        long contentLength
    ) {
        if (url == null) return;
        String scheme = Uri.parse(url).getScheme();
        scheme = scheme == null ? "" : scheme.toLowerCase(Locale.ROOT);
        if (!scheme.equals("http") && !scheme.equals("https")) {
            Toast.makeText(this, "This file cannot be downloaded here.", Toast.LENGTH_SHORT).show();
            return;
        }
        if (
            Build.VERSION.SDK_INT < Build.VERSION_CODES.Q &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.WRITE_EXTERNAL_STORAGE) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            pendingDownloadUrl = url;
            pendingDownloadUserAgent = userAgent;
            pendingDownloadContentDisposition = contentDisposition;
            pendingDownloadMimeType = mimeType;
            requestPermissions(new String[] { Manifest.permission.WRITE_EXTERNAL_STORAGE }, DOWNLOAD_PERMISSION);
            return;
        }
        enqueueDownload(url, userAgent, contentDisposition, mimeType);
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, @NonNull String[] permissions, @NonNull int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode != DOWNLOAD_PERMISSION) return;
        boolean granted = grantResults.length > 0 && grantResults[0] == PackageManager.PERMISSION_GRANTED;
        if (granted) {
            enqueueDownload(
                pendingDownloadUrl,
                pendingDownloadUserAgent,
                pendingDownloadContentDisposition,
                pendingDownloadMimeType
            );
        } else {
            Toast.makeText(this, "Allow storage to save the download.", Toast.LENGTH_SHORT).show();
        }
        pendingDownloadUrl = null;
        pendingDownloadUserAgent = null;
        pendingDownloadContentDisposition = null;
        pendingDownloadMimeType = null;
    }

    private void enqueueDownload(String url, String userAgent, String contentDisposition, String mimeType) {
        if (url == null) return;
        String name = URLUtil.guessFileName(url, contentDisposition, mimeType);
        if (name == null || name.isEmpty()) name = "download";
        name = name.replaceAll("[\\\\/:*?\"<>|\\p{Cntrl}]", "_");

        try {
            DownloadManager.Request request = new DownloadManager.Request(Uri.parse(url));
            request.setMimeType(mimeType);
            request.setTitle(name);
            request.setDescription("Neha");
            if (userAgent != null) request.addRequestHeader("User-Agent", userAgent);
            String cookie = CookieManager.getInstance().getCookie(url);
            if (cookie != null) request.addRequestHeader("Cookie", cookie);
            request.setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE_NOTIFY_COMPLETED);
            request.setDestinationInExternalPublicDir(Environment.DIRECTORY_DOWNLOADS, name);
            DownloadManager manager = (DownloadManager) getSystemService(Context.DOWNLOAD_SERVICE);
            manager.enqueue(request);
            Toast.makeText(this, "Downloading " + name, Toast.LENGTH_SHORT).show();
        } catch (RuntimeException refused) {
            Toast.makeText(this, "This file cannot be downloaded here.", Toast.LENGTH_SHORT).show();
        }
    }
}
