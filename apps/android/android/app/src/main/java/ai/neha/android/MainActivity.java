package ai.neha.android;

import android.Manifest;
import android.app.DownloadManager;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.content.res.ColorStateList;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Message;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.CookieManager;
import android.webkit.URLUtil;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;
import androidx.activity.OnBackPressedCallback;
import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.annotation.NonNull;
import androidx.core.content.ContextCompat;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowInsetsCompat;
import com.getcapacitor.BridgeActivity;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * The activity around the Space's page.
 *
 * <p>Two WebViews keep the shell's native surface away from the Space: the
 * Capacitor WebView only ever shows the bundled address and error pages, and
 * the Space itself runs in a plain WebView with no JavaScript interface. The
 * two share Android's cookie jar, so the Space's session and an MCP sign-in
 * keep working, while the Space page cannot call the shell's plugin.
 *
 * <p>The activity owns Android's Back action, file downloads, the file picker,
 * and the one provider sign-in window that has to cross origins.
 */
public class MainActivity extends BridgeActivity {

    private static final int DOWNLOAD_PERMISSION = 7001;

    // Whether the page's history entry is the root screen. This is the other
    // half of a contract with the browser client: ui/src/app/model/route.ts
    // documents the Screen fields written into history.state, and
    // routeContract.test.ts runs this script against the entries that route
    // writes. Change both halves together.
    private static final String ROOT_STATE_JS =
        "(function(){try{var s=history.state||null;" +
        "return s===null||(s.chat==null&&s.bot==null&&s.section==null&&!s.settings&&!s.search" +
        "&&!s.nehaDialog" +
        "&&(s.view==null||s.view==='chats'));}catch(e){return true;}})()";

    private static final String CHOOSER_BACK_JS =
        "(function(){try{return typeof window.nehaChooserBack==='function'" +
        "&&window.nehaChooserBack()===true;}catch(e){return false;}})()";

    // Whether the Console page in the Space WebView has an entry behind it.
    // The Navigation API sees cross-document and same-document entries
    // exactly. Older WebViews have no Navigation API, so they read the
    // monotonic step the Console writes into history.state
    // ({surface:'console', step, entry}) instead of history.length: the
    // length includes the forward stack and would keep answering true after
    // the user stepped back to the deepest entry, trapping Back in the
    // Console (a deep link to /console/account, then /console/spaces). The
    // shell evaluates this before stepping the Console's own history, so no
    // entry behind the Console falls back to the WebView's cross-document
    // stack and then to the Space root. Change the state shape together with
    // ui/src/pages/console's history writes.
    private static final String CONSOLE_BACK_JS =
        "(function(){try{var n=window.navigation;" +
        "if(n&&typeof n.canGoBack==='boolean')return n.canGoBack;" +
        "var s=history.state||null;" +
        "return !!(s&&s.surface==='console'&&typeof s.step==='number'&&s.step>0);" +
        "}catch(e){return false;}})()";

    private WebView local;
    private WebView space;
    private AppUpdater updater;
    private FrameLayout authLayer;
    private WebView auth;
    private FrameLayout rootLayer;
    private WebView rootView;
    private int openGeneration;
    private boolean spaceCommitted;
    private String committedSpaceUrl;
    private boolean spaceRequested;
    private String pendingSpaceUrl;
    private String lastRequested;
    private String lastSpaceUrl;
    private ValueCallback<Uri[]> pendingFileChooser;
    private boolean fileChooserMultiple;
    private ActivityResultLauncher<String[]> fileChooserLauncher;

    private String pendingDownloadUrl;
    private String pendingDownloadUserAgent;
    private String pendingDownloadContentDisposition;
    private String pendingDownloadMimeType;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        if ((getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
            // A debug build exposes its WebViews to Chrome so the shell can be
            // inspected while developing; a release build never does.
            WebView.setWebContentsDebuggingEnabled(true);
        }
        registerPlugin(NehaSpacePlugin.class);
        super.onCreate(savedInstanceState);

        local = getBridge().getWebView();
        configureLocalWebView();
        createSpaceWebView();
        if (updater != null) updater.start();
        fileChooserLauncher = registerForActivityResult(
            new ActivityResultContracts.OpenMultipleDocuments(),
            uris -> {
                ValueCallback<Uri[]> callback = pendingFileChooser;
                pendingFileChooser = null;
                if (callback == null) return;
                if (uris == null || uris.isEmpty()) {
                    callback.onReceiveValue(null);
                    return;
                }
                List<Uri> chosen = new ArrayList<>(uris);
                if (!fileChooserMultiple) chosen = chosen.subList(0, 1);
                callback.onReceiveValue(chosen.toArray(new Uri[0]));
            }
        );
        watchBack();

        String saved = new SpaceStore(this).spaces().activeOrigin();
        if (saved != null) openSpace(saved);
    }

    @Override
    public void onPause() {
        super.onPause();
        // Android may stop the process while the app is in the background; the
        // session cookie must survive that.
        CookieManager.getInstance().flush();
        if (space != null && space.getVisibility() != View.GONE) space.onPause();
        if (auth != null) auth.onPause();
        if (rootView != null) rootView.onPause();
        if (updater != null) updater.onPause();
    }

    @Override
    public void onResume() {
        super.onResume();
        if (space != null && spaceRequested && space.getVisibility() != View.GONE && rootView == null) {
            space.onResume();
        }
        if (auth != null) auth.onResume();
        if (rootView != null) rootView.onResume();
        if (updater != null) updater.onResume();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        if (updater != null) updater.onConfigurationChanged();
    }

    @Override
    public void onDestroy() {
        openGeneration++;
        closeRoot();
        closeAuth();
        if (space != null) {
            space.destroy();
            space = null;
        }
        if (updater != null) {
            updater.destroy();
            updater = null;
        }
        super.onDestroy();
    }

    private void configureLocalWebView() {
        if (local == null) return;
        CookieManager cookies = CookieManager.getInstance();
        cookies.setAcceptCookie(true);
        cookies.setAcceptThirdPartyCookies(local, false);
    }

    private void createSpaceWebView() {
        space = new WebView(this);
        WebSettings settings = space.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setDatabaseEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setAllowFileAccessFromFileURLs(false);
        settings.setAllowUniversalAccessFromFileURLs(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setSupportMultipleWindows(true);
        settings.setJavaScriptCanOpenWindowsAutomatically(false);
        settings.setMediaPlaybackRequiresUserGesture(true);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) settings.setSafeBrowsingEnabled(true);
        space.setBackgroundColor(Color.WHITE);
        CookieManager.getInstance().setAcceptThirdPartyCookies(space, false);
        space.setWebViewClient(new SpaceWebViewClient(this));
        space.setWebChromeClient(new SpaceWebChromeClient(this));
        space.setDownloadListener(this::download);

        LinearLayout shell = new LinearLayout(this);
        shell.setOrientation(LinearLayout.VERTICAL);

        LinearLayout banner = new LinearLayout(this);
        banner.setOrientation(LinearLayout.HORIZONTAL);
        banner.setGravity(Gravity.CENTER_VERTICAL);
        banner.setVisibility(View.GONE);

        TextView bannerText = new TextView(this);
        bannerText.setTextSize(14);
        bannerText.setSingleLine(true);
        bannerText.setEllipsize(android.text.TextUtils.TruncateAt.END);
        bannerText.setGravity(Gravity.CENTER_VERTICAL);
        bannerText.setPadding(dp(16), 0, dp(4), 0);
        banner.addView(bannerText, new LinearLayout.LayoutParams(
            0,
            ViewGroup.LayoutParams.MATCH_PARENT,
            1
        ));

        Button update = quietBannerButton("Update");
        Button later = quietBannerButton("Later");
        banner.addView(update, new LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT,
            ViewGroup.LayoutParams.MATCH_PARENT
        ));
        banner.addView(later, new LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT,
            ViewGroup.LayoutParams.MATCH_PARENT
        ));

        View divider = new View(this);
        divider.setVisibility(View.GONE);
        shell.addView(banner, new LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            dp(44)
        ));
        shell.addView(divider, new LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            dp(1)
        ));
        shell.addView(space, new LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            0,
            1
        ));

        ViewGroup content = findViewById(android.R.id.content);
        if (content == null) return;
        content.addView(shell, new FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.MATCH_PARENT
        ));
        // INVISIBLE keeps the WebViews attached and measured while the address
        // page remains visible; a GONE WebView is not guaranteed a first-frame
        // callback when it later becomes visible. This column takes the top
        // inset itself, leaving Capacitor's SystemBars handling on the local
        // WebView untouched.
        shell.setVisibility(View.INVISIBLE);
        ViewCompat.setOnApplyWindowInsetsListener(
            shell,
            (view, insets) -> {
                Insets bars = insets.getInsets(
                    WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout()
                );
                view.setPadding(bars.left, bars.top, bars.right, 0);
                // This column consumes the top and horizontal bars; the Space's
                // WebView keeps the bottom bar and the IME for its own layout.
                return new WindowInsetsCompat.Builder(insets)
                    .setInsets(
                        WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout(),
                        Insets.of(0, 0, 0, bars.bottom)
                    )
                    .build();
            }
        );
        ViewCompat.requestApplyInsets(shell);
        space.setVisibility(View.INVISIBLE);
        updater = new AppUpdater(this, shell, banner, divider, bannerText, update, later);
    }

    private Button quietBannerButton(String label) {
        Button button = new Button(this);
        button.setText(label);
        button.setAllCaps(false);
        button.setTextSize(13);
        button.setMinWidth(0);
        button.setMinimumWidth(0);
        button.setMinHeight(0);
        button.setMinimumHeight(0);
        button.setPadding(dp(10), 0, dp(10), 0);
        TypedValue highlight = new TypedValue();
        getTheme().resolveAttribute(android.R.attr.colorControlHighlight, highlight, true);
        // A mask bounds the ripple to this button instead of the whole window.
        button.setBackground(
            new RippleDrawable(ColorStateList.valueOf(highlight.data), null, new ColorDrawable(Color.WHITE))
        );
        button.setStateListAnimator(null);
        return button;
    }

    /** Shows the Space. Only the Space WebView ever receives this address. */
    void openSpace(String url) {
        openSpace(url, true);
    }

    void openSpace(String url, boolean discoverBootstrap) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            lastRequested = url;
            if (space == null || local == null) return;
            closeAuth();
            closeRoot();
            int generation = ++openGeneration;
            String nextOrigin = SpaceAddress.originOf(url);
            if (discoverBootstrap && nextOrigin != null) {
                SpaceList list = new SpaceStore(this).spaces();
                if (list.savedOrigin(nextOrigin) != null && list.addressModeOf(nextOrigin) == null) {
                    prepareSpaceLoad(url);
                    new Thread(
                        () -> {
                            SpaceBootstrap bootstrap = NehaSpacePlugin.fetchBootstrap(nextOrigin);
                            if (bootstrap != null) {
                                new SpaceStore(MainActivity.this).setBootstrap(nextOrigin, bootstrap);
                            }
                            runOnUiThread(() -> {
                                if (generation != openGeneration || isFinishing() || isDestroyed() || !spaceRequested) {
                                    return;
                                }
                                loadSpaceInWebView(url, null);
                            });
                        },
                        "neha-space-bootstrap"
                    ).start();
                    return;
                }
            }
            loadSpaceInWebView(url, null);
        });
    }

    private void prepareSpaceLoad(String url) {
        String committedOrigin = SpaceAddress.originOf(committedSpaceUrl);
        String nextOrigin = SpaceAddress.originOf(url);
        boolean sameSpace = nextOrigin != null && nextOrigin.equals(committedOrigin);
        if (!sameSpace) {
            space.stopLoading();
            committedSpaceUrl = null;
            lastSpaceUrl = null;
            spaceCommitted = false;
        }
        spaceRequested = true;
        pendingSpaceUrl = url;
        if (!spaceCommitted) {
            local.setVisibility(View.VISIBLE);
            space.setVisibility(View.INVISIBLE);
            if (updater != null) updater.setSpaceVisible(false);
        }
    }

    private void loadSpaceInWebView(String url, Map<String, String> headers) {
        if (space == null || local == null) return;
        String committedOrigin = SpaceAddress.originOf(committedSpaceUrl);
        String nextOrigin = SpaceAddress.originOf(url);
        boolean sameSpace = nextOrigin != null && nextOrigin.equals(committedOrigin);
        if (!sameSpace) {
            // A new origin must not inherit the previous Space's committed
            // page or handoff state. History is cleared only after the new
            // origin commits. Cookies and DOM storage stay in Android's
            // jar, so each Space keeps its own session.
            space.stopLoading();
            committedSpaceUrl = null;
            lastSpaceUrl = null;
            spaceCommitted = false;
        }
        spaceRequested = true;
        pendingSpaceUrl = url;
        // Keep the address or previous page visible until the Space has a
        // committed first frame. Showing an empty WebView first is the
        // white flash the user sees when entering a Space.
        boolean sameDocument = headers == null
            && sameSpace
            && SpaceAddress.sameDocument(committedSpaceUrl, url);
        if (spaceCommitted || sameDocument) {
            local.setVisibility(View.GONE);
            space.setVisibility(View.VISIBLE);
            spaceCommitted = true;
        } else {
            local.setVisibility(View.VISIBLE);
            space.setVisibility(View.INVISIBLE);
        }
        if (updater != null) updater.setSpaceVisible(space.getVisibility() == View.VISIBLE);
        space.onResume();
        if (headers != null) {
            space.loadUrl(url, headers);
        } else {
            space.loadUrl(url);
        }
    }

    /** Shows the bundled chooser; the Space stays loaded but hidden. */
    void showChooser() {
        showChooser(null);
    }

    /** Shows the chooser with an optional one-shot native notice. */
    void showChooser(String query) {
        runOnUiThread(() -> {
            openGeneration++;
            closeAuth();
            closeRoot();
            lastRequested = null;
            lastSpaceUrl = null;
            leaveSpace();
            if (local == null) {
                finish();
                return;
            }
            local.setVisibility(View.VISIBLE);
            local.loadUrl(localUrl() + "/index.html" + (query == null ? "" : query));
        });
    }

    /** Shows the bundled retry screen after the Space failed to load. */
    void showError() {
        runOnUiThread(() -> {
            openGeneration++;
            closeAuth();
            closeRoot();
            leaveSpace();
            committedSpaceUrl = null;
            lastSpaceUrl = null;
            if (local == null) {
                finish();
                return;
            }
            local.setVisibility(View.VISIBLE);
            local.loadUrl(localUrl() + "/error.html");
        });
    }

    /** Retries the last Space address from the bundled error screen. */
    void retrySpace() {
        runOnUiThread(() -> {
            String target = lastRequested != null
                ? lastRequested
                : new SpaceStore(this).spaces().activeOrigin();
            if (target == null) {
                showChooser();
            } else {
                openSpace(target);
            }
        });
    }

    /** Loads a same-origin popup in the Space's own WebView. */
    void openInSpace(String url) {
        runOnUiThread(() -> {
            if (space == null) return;
            openGeneration++;
            closeRoot();
            spaceRequested = true;
            pendingSpaceUrl = url;
            spaceCommitted = true;
            space.setVisibility(View.VISIBLE);
            space.onResume();
            space.loadUrl(url);
            if (local != null) local.setVisibility(View.GONE);
            if (updater != null) updater.setSpaceVisible(true);
        });
    }

    /** Returns the active Space's validated deployment root origin, or null. */
    String activeRootOrigin() {
        SpaceList list = new SpaceStore(this).spaces();
        String active = list.activeOrigin();
        if (active == null) return null;
        SpaceBootstrap bootstrap = list.bootstrapOf(active);
        if (bootstrap == null || !bootstrap.isSubdomain()) return null;
        String rootOrigin = bootstrap.rootOrigin();
        return SpaceBootstrap.isDirectSubdomainOf(active, rootOrigin) ? rootOrigin : null;
    }

    /**
     * Opens a validated deployment root page in a dedicated overlay WebView
     * without Capacitor's bridge, keeping the Space WebView locked to its own
     * origin while sharing Android's CookieManager.
     */
    void openRoot(String rootOrigin, String url) {
        String normalizedRoot = SpaceBootstrap.normalizeRootOrigin(rootOrigin);
        if (normalizedRoot == null || !SpaceBootstrap.isRootOriginUrl(normalizedRoot, url)) return;
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            closeAuth();
            closeRoot();
            if (space != null && space.getVisibility() != View.GONE) space.onPause();
            if (updater != null) updater.setSpaceVisible(false);

            FrameLayout layer = new FrameLayout(this);
            layer.setBackgroundColor(Color.WHITE);
            WebView view = new WebView(this);
            WebSettings settings = view.getSettings();
            settings.setJavaScriptEnabled(true);
            settings.setDomStorageEnabled(true);
            settings.setDatabaseEnabled(true);
            settings.setAllowFileAccess(false);
            settings.setAllowContentAccess(false);
            settings.setAllowFileAccessFromFileURLs(false);
            settings.setAllowUniversalAccessFromFileURLs(false);
            settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
            settings.setSupportMultipleWindows(false);
            settings.setJavaScriptCanOpenWindowsAutomatically(false);
            settings.setMediaPlaybackRequiresUserGesture(true);
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) settings.setSafeBrowsingEnabled(true);
            CookieManager.getInstance().setAcceptThirdPartyCookies(view, false);
            view.setBackgroundColor(Color.WHITE);
            view.setWebViewClient(new RootWebViewClient(this, normalizedRoot));
            view.setWebChromeClient(
                new WebChromeClient() {
                    @Override
                    public void onCloseWindow(WebView window) {
                        closeRootWindow(window);
                    }
                }
            );

            layer.addView(view, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            ));
            ViewCompat.setOnApplyWindowInsetsListener(
                layer,
                (container, insets) -> {
                    Insets bars = insets.getInsets(
                        WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout()
                    );
                    container.setPadding(bars.left, bars.top, bars.right, 0);
                    return new WindowInsetsCompat.Builder(insets)
                        .setInsets(
                            WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout(),
                            Insets.of(0, 0, 0, bars.bottom)
                        )
                        .build();
                }
            );

            ViewGroup content = findViewById(android.R.id.content);
            if (content == null) {
                view.destroy();
                return;
            }
            content.addView(layer, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            ));
            ViewCompat.requestApplyInsets(layer);
            rootLayer = layer;
            rootView = view;
            view.loadUrl(url);
        });
    }

    /**
     * Completes a validated one-time {@code /__auth?code=…} handoff from the
     * deployment root in the Space WebView with the required root Referer.
     */
    void openRootHandoff(String rootOrigin, SpaceBootstrap.Handoff handoff) {
        if (handoff == null) return;
        String normalizedRoot = SpaceBootstrap.normalizeRootOrigin(rootOrigin);
        if (normalizedRoot == null) return;
        SpaceBootstrap metadata = SpaceBootstrap.of(
            handoff.origin(),
            SpaceBootstrap.MODE_SUBDOMAIN,
            normalizedRoot
        );
        if (metadata == null) return;

        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed() || space == null || local == null) return;
            closeRoot();
            closeAuth();
            CookieManager.getInstance().flush();

            SpaceStore store = new SpaceStore(this);
            String activeOrigin = store.spaces().activeOrigin();
            String handoffOrigin = handoff.origin();
            if (!handoffOrigin.equals(activeOrigin)) {
                try {
                    if (!store.saveSpaceWithBootstrap(handoffOrigin, metadata)) {
                        showChooser();
                        return;
                    }
                } catch (IllegalArgumentException conflict) {
                    showError();
                    return;
                }
            } else {
                store.setBootstrap(handoffOrigin, metadata);
            }

            openGeneration++;
            // Never retain the one-time /__auth?code=... URL in lastRequested.
            lastRequested = handoffOrigin + "/";
            loadSpaceInWebView(
                handoff.url(),
                Collections.singletonMap("Referer", normalizedRoot + "/")
            );
        });
    }

    boolean isRoot(WebView view) {
        return view != null && view == rootView;
    }

    void closeRootWindow(WebView window) {
        runOnUiThread(() -> {
            if (window != null && window == rootView) closeRootAndReturn();
        });
    }

    void closeRoot() {
        WebView view = rootView;
        FrameLayout layer = rootLayer;
        rootView = null;
        rootLayer = null;
        if (view != null) view.stopLoading();
        if (layer != null && layer.getParent() instanceof ViewGroup) {
            ((ViewGroup) layer.getParent()).removeView(layer);
        }
        if (view != null) view.destroy();
    }

    private void closeRootAndReturn() {
        closeRoot();
        if (spaceCommitted && space != null && spaceRequested) {
            if (local != null) local.setVisibility(View.GONE);
            space.setVisibility(View.VISIBLE);
            space.onResume();
            if (updater != null) updater.setSpaceVisible(true);
        } else {
            showChooser();
        }
    }

    boolean isSpaceAddress(String url) {
        SpaceList list = new SpaceStore(this).spaces();
        String origin = list.activeOrigin();
        if (origin == null) return false;
        if (SpaceAddress.sameOrigin(url, origin)) return true;
        String target = SpaceAddress.originOf(url);
        return target != null
            && SpaceAddress.canonicalLocalRedirect(origin, url)
            && !list.hasHostnameConflict(target);
    }

    /** A canonical loopback redirect blocked by another saved port. */
    boolean isBlockedCanonical(String url) {
        SpaceList list = new SpaceStore(this).spaces();
        String origin = list.activeOrigin();
        String target = SpaceAddress.originOf(url);
        return origin != null
            && target != null
            && SpaceAddress.canonicalLocalRedirect(origin, url)
            && list.hasHostnameConflict(target);
    }

    boolean isSpaceRequested() {
        return spaceRequested;
    }

    boolean isPendingSpace(String url) {
        return spaceRequested && url != null && url.equals(pendingSpaceUrl);
    }

    boolean isSpaceRequest(String url) {
        return spaceRequested && isSpaceAddress(url);
    }

    /** Cancels the Space handoff before a bundled local screen takes over. */
    private void leaveSpace() {
        spaceRequested = false;
        pendingSpaceUrl = null;
        spaceCommitted = false;
        // Keep the committed address: returning to the same document with only
        // a new invitation fragment may not produce another commit callback.
        if (space != null) {
            space.stopLoading();
            space.setVisibility(View.GONE);
            space.onPause();
        }
        if (updater != null) updater.setSpaceVisible(false);
    }

    void onSpacePageStarted(String url) {
        if (!spaceRequested || url == null || !isSpaceAddress(url)) return;
        pendingSpaceUrl = url;
        String origin = new SpaceStore(this).spaces().activeOrigin();
        if (origin != null && SpaceAddress.sameOrigin(url, origin) && !SpaceBootstrap.isHandoffPath(url)) {
            // Keep the address the load was asked for until it succeeds: an
            // initial invitation that fails must be retried with its path and
            // fragment intact, not replaced by the Space root. Never retain a
            // one-time /__auth handoff URL.
            lastSpaceUrl = url;
        }
    }

    void onSpacePageFinished(String url) {
        if (!isPendingSpace(url)) return;
        SpaceStore store = new SpaceStore(this);
        String origin = store.spaces().activeOrigin();
        if (origin == null) return;
        if (SpaceAddress.sameOrigin(url, origin)) {
            lastRequested = origin;
            lastSpaceUrl = SpaceBootstrap.isHandoffPath(url) ? origin + "/" : url;
            return;
        }
        if (SpaceAddress.canonicalLocalRedirect(origin, url)) {
            String canonical = SpaceAddress.originOf(url);
            if (canonical != null) {
                if (store.replaceOrigin(origin, canonical)) lastRequested = canonical;
                lastSpaceUrl = url;
            }
        }
    }

    /** Reveals the Space only after its first frame is committed. */
    void onSpacePageCommitVisible(String url) {
        if (!isPendingSpace(url)) return;
        runOnUiThread(() -> {
            if (space == null || local == null) return;
            boolean changedSpace = !SpaceAddress.sameOrigin(committedSpaceUrl, url);
            spaceCommitted = true;
            String origin = SpaceAddress.originOf(url);
            committedSpaceUrl = SpaceBootstrap.isHandoffPath(url) && origin != null
                ? origin + "/"
                : url;
            if (changedSpace) {
                // The new document is now the current history entry, so this
                // removes the previous Space without clearing the one we show.
                space.clearHistory();
            }
            space.setVisibility(View.VISIBLE);
            local.setVisibility(View.GONE);
            if (updater != null) updater.setSpaceVisible(true);
            ViewCompat.requestApplyInsets(space);
        });
    }

    void restoreSpace(WebView view) {
        String target = lastSpaceUrl != null
            ? lastSpaceUrl
            : new SpaceStore(this).spaces().activeOrigin();
        if (target == null) {
            showChooser();
        } else {
            spaceRequested = true;
            pendingSpaceUrl = target;
            view.loadUrl(target);
        }
    }

    /**
     * A provider sign-in needs one browser: the Space's bind page sets a nonce
     * cookie and the provider's callback reads it. Opening the provider in the
     * system browser would leave that cookie in another jar, so the Space
     * would refuse the callback. This window shares the app's cookie jar and
     * has no native bridge.
     */
    boolean openAuthWindow(Message resultMsg) {
        runOnUiThread(() -> {
            closeAuth();
            if (resultMsg == null || !(resultMsg.obj instanceof WebView.WebViewTransport)) return;

            FrameLayout layer = new FrameLayout(this);
            layer.setBackgroundColor(Color.WHITE);
            WebView view = new WebView(this);
            WebSettings settings = view.getSettings();
            settings.setJavaScriptEnabled(true);
            settings.setDomStorageEnabled(true);
            settings.setAllowFileAccess(false);
            settings.setAllowContentAccess(false);
            settings.setAllowFileAccessFromFileURLs(false);
            settings.setAllowUniversalAccessFromFileURLs(false);
            settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
            settings.setSupportMultipleWindows(false);
            settings.setJavaScriptCanOpenWindowsAutomatically(false);
            CookieManager.getInstance().setAcceptThirdPartyCookies(view, false);
            view.setBackgroundColor(Color.WHITE);
            view.setWebViewClient(new AuthWebViewClient(this));
            view.setWebChromeClient(
                new WebChromeClient() {
                    @Override
                    public void onCloseWindow(WebView window) {
                        closeAuthWindow(window);
                    }
                }
            );

            layer.addView(view, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            ));
            Button close = new Button(this);
            close.setText("Close");
            close.setAllCaps(false);
            close.setTextColor(Color.BLACK);
            close.setBackgroundColor(Color.WHITE);
            close.setElevation(dp(6));
            FrameLayout.LayoutParams closeParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            );
            closeParams.gravity = Gravity.TOP | Gravity.END;
            closeParams.setMargins(0, dp(12), dp(12), 0);
            close.setOnClickListener(ignored -> closeAuth());
            layer.addView(close, closeParams);

            ViewGroup content = findViewById(android.R.id.content);
            if (content == null) return;
            content.addView(layer, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            ));
            authLayer = layer;
            auth = view;

            WebView.WebViewTransport transport = (WebView.WebViewTransport) resultMsg.obj;
            transport.setWebView(view);
            resultMsg.sendToTarget();
        });
        return true;
    }

    boolean isAuth(WebView view) {
        return view != null && view == auth;
    }

    void closeAuthWindow(WebView window) {
        runOnUiThread(() -> {
            if (window != null && window == auth) closeAuth();
        });
    }

    void closeAuth() {
        WebView view = auth;
        FrameLayout layer = authLayer;
        auth = null;
        authLayer = null;
        if (view != null) view.stopLoading();
        if (layer != null && layer.getParent() instanceof ViewGroup) {
            ((ViewGroup) layer.getParent()).removeView(layer);
        }
        if (view != null) view.destroy();
    }

    boolean showFileChooser(ValueCallback<Uri[]> callback, WebChromeClient.FileChooserParams params) {
        if (fileChooserLauncher == null) return false;
        pendingFileChooser = callback;
        fileChooserMultiple = params.getMode() == WebChromeClient.FileChooserParams.MODE_OPEN_MULTIPLE;
        List<String> types = new ArrayList<>();
        String[] accepted = params.getAcceptTypes();
        if (accepted != null) {
            for (String type : accepted) {
                if (type != null && type.contains("/")) types.add(type);
            }
        }
        if (types.isEmpty()) types.add("*/*");
        fileChooserLauncher.launch(types.toArray(new String[0]));
        return true;
    }

    private void watchBack() {
        getOnBackPressedDispatcher().addCallback(
            this,
            new OnBackPressedCallback(true) {
                @Override
                public void handleOnBackPressed() {
                    if (auth != null) {
                        closeAuth();
                        return;
                    }
                    if (rootView != null) {
                        if (rootView.canGoBack()) {
                            rootView.goBack();
                        } else {
                            closeRootAndReturn();
                        }
                        return;
                    }
                    if (local != null && local.getVisibility() == View.VISIBLE) {
                        String shown = local.getUrl();
                        if (isLocalPage(shown, localUrl(), "/error.html")) {
                            showChooser();
                        } else {
                            local.evaluateJavascript(
                                CHOOSER_BACK_JS,
                                value -> {
                                    if (!"true".equals(value)) finish();
                                }
                            );
                        }
                        return;
                    }
                    if (space != null && space.getVisibility() == View.VISIBLE) {
                        String shown = space.getUrl();
                        if (shown == null) {
                            finish();
                            return;
                        }
                        SpaceList list = new SpaceStore(MainActivity.this).spaces();
                        String activeOrigin = list.activeOrigin();
                        SpaceBootstrap bootstrap = list.bootstrapOf(activeOrigin);
                        if (SpaceBootstrap.isConsolePage(activeOrigin, bootstrap, shown)) {
                            // The Hosted Console keeps its route in history state
                            // (often null) and its sections as same-document
                            // entries, so the Space's root-state contract does not
                            // describe it. Step the Console's own history first;
                            // with no Console entry behind it, step the WebView's
                            // own stack for a cross-document page (Space root ->
                            // Console), and only then return to the Space root
                            // rather than leaving for the chooser.
                            String consoleUrl = shown;
                            space.evaluateJavascript(
                                CONSOLE_BACK_JS,
                                value -> {
                                    if (space == null || !consoleUrl.equals(space.getUrl())) return;
                                    if ("true".equals(value)) {
                                        space.evaluateJavascript("history.back()", null);
                                    } else if (space.canGoBack()) {
                                        space.goBack();
                                    } else if (activeOrigin != null) {
                                        space.loadUrl(activeOrigin + "/");
                                    } else {
                                        showChooser();
                                    }
                                }
                            );
                            return;
                        }
                        // The client keeps its phone routes as history state, not
                        // as URL changes, so ask it whether a Chat, library, or
                        // other surface is open before deciding what Back means.
                        space.evaluateJavascript(
                            ROOT_STATE_JS,
                            value -> {
                                if (!"true".equals(value)) {
                                    // Android's canGoBack() does not count the
                                    // client's same-document pushState entries,
                                    // so step its own history instead.
                                    space.evaluateJavascript("history.back()", null);
                                    return;
                                }
                                if (new SpaceStore(MainActivity.this).spaces().activeOrigin() != null) {
                                    showChooser();
                                } else {
                                    finish();
                                }
                            }
                        );
                        return;
                    }
                    finish();
                }
            }
        );
    }

    AppUpdater appUpdater() {
        return updater;
    }

    private String localUrl() {
        return getBridge() == null ? null : getBridge().getLocalUrl();
    }

    private boolean isLocalPage(String shown, String local, String path) {
        if (shown == null || local == null) return false;
        return path.equals(Uri.parse(shown).getPath()) && SpaceAddress.sameOrigin(shown, local);
    }

    void openExternal(Uri url) {
        try {
            startActivity(new Intent(Intent.ACTION_VIEW, url));
        } catch (ActivityNotFoundException | SecurityException ignored) {
            // No app accepts the address; staying put is the safe answer.
        }
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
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
