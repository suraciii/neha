package ai.neha.android;

import android.Manifest;
import android.app.DownloadManager;
import android.content.ActivityNotFoundException;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.content.res.ColorStateList;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.RippleDrawable;
import android.media.MediaScannerConnection;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Message;
import android.provider.MediaStore;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.CookieManager;
import android.webkit.MimeTypeMap;
import android.webkit.PermissionRequest;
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
import androidx.activity.EdgeToEdge;
import androidx.activity.OnBackPressedCallback;
import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.annotation.NonNull;
import androidx.annotation.RequiresApi;
import androidx.appcompat.app.AlertDialog;
import androidx.core.content.ContextCompat;
import androidx.core.content.FileProvider;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.core.view.WindowInsetsControllerCompat;
import androidx.webkit.JavaScriptReplyProxy;
import androidx.webkit.WebMessageCompat;
import androidx.webkit.WebViewCompat;
import androidx.webkit.WebViewFeature;
import com.getcapacitor.BridgeActivity;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * The activity around the Space's page.
 *
 * <p>Two WebViews keep the shell's native surface away from the Space: the
 * Capacitor WebView only ever shows the bundled address and error pages, and
 * the Space itself runs in a plain WebView with no Capacitor bridge and no
 * privileged JavaScript interface. The two share Android's cookie jar, so the
 * Space's session and an MCP sign-in keep working, while the Space page
 * cannot call the shell's plugin. The only objects the Space page can reach
 * are two write-only {@code WebMessageListener} channels bound to the active
 * Space's exact origin: {@link ExportDownload#OBJECT_NAME}, which saves a
 * file, and {@link VoiceCallSignal#OBJECT_NAME}, which carries nothing but a
 * conversation's start and end; neither exposes a reply proxy or any shell
 * operation.
 *
 * <p>The activity owns Android's Back action, file downloads, the file picker,
 * and the one provider sign-in window that has to cross origins. A direct
 * Space is reached through {@link DirectSession}'s loopback bridge, whose
 * gate cookie goes to Android's jar for that one origin and nowhere else;
 * the Space WebView stays a plain WebView with no bridge other than those two
 * write-only channels.
 */
public class MainActivity extends BridgeActivity implements DirectSession.View {

    private static final int DOWNLOAD_PERMISSION = 7001;
    private static final String IMAGE_ALBUM = "Neha";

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
    private CustomTabsAuth customTabsAuth;
    private AlertDialog deepLinkDialog;
    private AlertDialog directPairDialog;
    private AlertDialog errorDialog;
    private DirectSession directSession;
    private DirectDownload directDownload;
    /** The exact origin currently allowed to use the write-only export channel, or null. */
    private String exportOrigin;
    /** The exact origin currently allowed to use the write-only voice call channel, or null. */
    private String voiceCallOrigin;
    /** The live voice conversation the page reported, and what onPause defers for it. */
    private final VoiceCallLifecycle voiceCall = new VoiceCallLifecycle();
    private FrameLayout authLayer;
    private WebView auth;
    private Button authClose;
    private FrameLayout rootLayer;
    private WebView rootView;
    private LinearLayout spaceShell;
    private int openGeneration;
    private boolean spaceCommitted;
    private String committedSpaceUrl;
    private boolean spaceRequested;
    private String pendingSpaceUrl;
    private String lastRequested;
    private String lastSpaceUrl;
    private ValueCallback<Uri[]> pendingFileChooser;
    private boolean fileChooserMultiple;
    private boolean pendingFileChooserCapture;
    private File pendingCaptureFile;
    private Uri pendingCaptureUri;
    private ActivityResultLauncher<String[]> fileChooserLauncher;
    private ActivityResultLauncher<String[]> singleFileChooserLauncher;
    private ActivityResultLauncher<Uri> takePictureLauncher;
    private ActivityResultLauncher<String> cameraPermissionLauncher;
    private ActivityResultLauncher<String[]> mediaPermissionLauncher;
    private PermissionRequest pendingMediaPermission;
    private String[] pendingMediaResources;
    private PermissionRequest awaitingMediaPermission;
    private String[] awaitingMediaResources;
    private AlertDialog mediaPermissionDialog;

    private String pendingDownloadUrl;
    private String pendingDownloadUserAgent;
    private String pendingDownloadContentDisposition;
    private String pendingDownloadMimeType;
    private String pendingExportMessage;
    private boolean storagePermissionPending;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        if ((getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
            // A debug build exposes its WebViews to Chrome so the shell can be
            // inspected while developing; a release build never does.
            WebView.setWebContentsDebuggingEnabled(true);
        }
        registerPlugin(NehaSpacePlugin.class);
        super.onCreate(savedInstanceState);
        EdgeToEdge.enable(this);

        local = getBridge().getWebView();
        configureLocalWebView();
        createSpaceWebView();
        directDownload = new DirectDownload(this);
        directSession = new DirectSession(
            this,
            new SpaceStore(this),
            DirectSession.facade(getApplicationContext()),
            this
        );
        customTabsAuth = new CustomTabsAuth(this);
        applySurfaceTheme();
        if (updater != null) updater.start();
        fileChooserLauncher = registerForActivityResult(
            new ActivityResultContracts.OpenMultipleDocuments(),
            this::deliverFileChooserResult
        );
        singleFileChooserLauncher = registerForActivityResult(
            new ActivityResultContracts.OpenDocument(),
            uri -> deliverFileChooserResult(uri == null ? null : Collections.singletonList(uri))
        );
        takePictureLauncher = registerForActivityResult(
            new ActivityResultContracts.TakePicture() {
                @Override
                public Intent createIntent(@NonNull Context context, @NonNull Uri input) {
                    Intent intent = super.createIntent(context, input);
                    intent.addFlags(
                        Intent.FLAG_GRANT_READ_URI_PERMISSION |
                            Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                    );
                    return intent;
                }
            },
            this::onTakePictureResult
        );
        cameraPermissionLauncher = registerForActivityResult(
            new ActivityResultContracts.RequestPermission(),
            this::onCameraPermissionResult
        );
        mediaPermissionLauncher = registerForActivityResult(
            new ActivityResultContracts.RequestMultiplePermissions(),
            results -> onMediaSystemPermissionsResult()
        );
        watchBack();

        if (handleIncomingIntent(getIntent())) {
            clearHandledIntent();
        } else {
            String saved = new SpaceStore(this).spaces().activeOrigin();
            if (saved != null) openSpace(saved);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        if (handleIncomingIntent(intent)) {
            clearHandledIntent();
        }
    }

    @Override
    public void onPause() {
        super.onPause();
        // Android may stop the process while the app is in the background; a
        // hosted session cookie must survive that. A running direct bridge's
        // gate is intentionally memory-only and is cleared before the next flush.
        if (directSession == null || !directSession.isRunning()) CookieManager.getInstance().flush();
        // A live voice conversation keeps the Space WebView and a direct
        // Space's bridge running through the pause, with VoiceCallService
        // holding the process up; the end of the conversation applies what
        // is skipped here.
        boolean keepForCall = voiceCall.appBackground();
        // The bridge of a direct Space keeps running only through a short
        // trip away; DirectLifecycle stops it after its grace period.
        if (directSession != null && !keepForCall) directSession.appBackground();
        if (space != null && space.getVisibility() != View.GONE && !keepForCall) space.onPause();
        if (auth != null) auth.onPause();
        if (rootView != null) rootView.onPause();
        if (updater != null) updater.onPause();
    }

    @Override
    public void onResume() {
        super.onResume();
        voiceCall.appForeground();
        reconcileVoiceCallService();
        if (directSession != null) directSession.appForeground();
        if (space != null && spaceRequested && space.getVisibility() != View.GONE && rootView == null) {
            space.onResume();
        }
        if (auth != null) auth.onResume();
        if (rootView != null) rootView.onResume();
        if (updater != null) updater.onResume();
        if (customTabsAuth != null) customTabsAuth.pokePoll();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        applySurfaceTheme();
        if (updater != null) updater.onConfigurationChanged();
    }

    @Override
    public void onDestroy() {
        openGeneration++;
        cancelPendingFileChooser();
        denyAllMediaPermissions();
        dismissDeepLinkDialog();
        dismissDirectPairDialog();
        dismissErrorDialog();
        removeExportListener();
        removeVoiceCallListener();
        VoiceCallService.stop();
        if (directDownload != null) {
            directDownload.shutdown();
            directDownload = null;
        }
        if (directSession != null) {
            directSession.close();
            directSession = null;
        }
        if (customTabsAuth != null) {
            customTabsAuth.cancel();
            customTabsAuth = null;
        }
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

    private boolean isNightMode() {
        return (getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK)
            == Configuration.UI_MODE_NIGHT_YES;
    }

    private int surfaceGroundColor() {
        return isNightMode() ? 0xFF0A0A0A : Color.WHITE;
    }

    /**
     * Applies the shell's light or dark surface. The Activity updates the
     * DecorView, system-bar appearances, and every native surface on each
     * configuration change so the Space WebView, overlays, and bundled pages
     * stay in sync with the device theme.
     */
    private void applySurfaceTheme() {
        boolean night = isNightMode();
        int ground = surfaceGroundColor();
        int ink = night ? 0xFFF5F5F5 : 0xFF0A0A0A;
        if (getWindow() != null) {
            View decor = getWindow().getDecorView();
            if (decor != null) {
                decor.setBackgroundColor(ground);
                WindowInsetsControllerCompat controller = WindowCompat.getInsetsController(
                    getWindow(),
                    decor
                );
                if (controller != null) {
                    controller.setAppearanceLightStatusBars(!night);
                    controller.setAppearanceLightNavigationBars(!night);
                }
            }
        }
        if (local != null) local.setBackgroundColor(ground);
        if (spaceShell != null) spaceShell.setBackgroundColor(ground);
        if (space != null) space.setBackgroundColor(ground);
        if (rootLayer != null) rootLayer.setBackgroundColor(ground);
        if (rootView != null) rootView.setBackgroundColor(ground);
        if (authLayer != null) authLayer.setBackgroundColor(ground);
        if (auth != null) auth.setBackgroundColor(ground);
        if (authClose != null) {
            authClose.setTextColor(ink);
            authClose.setBackgroundColor(night ? 0xFF1A1A1A : Color.WHITE);
        }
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
        // The Space page reads this tag to know it runs inside the shell. The
        // WebView's own agent stays the base; the auth window and the root
        // view keep the plain agent.
        String agent = settings.getUserAgentString();
        if (agent == null || agent.trim().isEmpty()) agent = WebSettings.getDefaultUserAgent(this);
        settings.setUserAgentString(UserAgentTag.appendTag(agent, BuildConfig.VERSION_NAME));
        space.setBackgroundColor(surfaceGroundColor());
        CookieManager.getInstance().setAcceptThirdPartyCookies(space, false);
        space.setWebViewClient(new SpaceWebViewClient(this));
        space.setWebChromeClient(new SpaceWebChromeClient(this));
        space.setDownloadListener(this::download);

        LinearLayout shell = new LinearLayout(this);
        shell.setOrientation(LinearLayout.VERTICAL);
        shell.setBackgroundColor(surfaceGroundColor());
        spaceShell = shell;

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

        Button update = quietBannerButton(getString(R.string.update_action));
        Button later = quietBannerButton(getString(R.string.update_not_now));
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
        if (OidcHandoff.extractSpaceInviteToken(url) != null && customTabsAuth != null) {
            customTabsAuth.maybeStartInvite(url, () -> openSpaceDirect(url, discoverBootstrap));
            return;
        }
        openSpaceDirect(url, discoverBootstrap);
    }

    private void openSpaceDirect(String url, boolean discoverBootstrap) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            if (customTabsAuth != null) customTabsAuth.cancel();
            lastRequested = url;
            if (space == null || local == null) return;
            closeAuth();
            closeRoot();
            int generation = ++openGeneration;
            if (directSession.isDirect(url)) {
                openDirectSpace(url);
                return;
            }
            String nextOrigin = SpaceAddress.originOf(url);
            if (discoverBootstrap && nextOrigin != null) {
                SpaceList list = new SpaceStore(this).spaces();
                if (list.savedOrigin(nextOrigin) != null && list.addressModeOf(nextOrigin) == null) {
                    prepareSpaceLoad(url);
                    new Thread(
                        () -> {
                            // A deployment root saved by an earlier release is
                            // the Account's entry point, not a Space: its
                            // Console belongs in the bridge-less root overlay,
                            // where opening a Space completes in the app.
                            NehaSpacePlugin.AddressKind kind =
                                NehaSpacePlugin.classifyAddress(nextOrigin);
                            if (kind != null && kind.deploymentRoot != null) {
                                new SpaceStore(MainActivity.this).forget(nextOrigin);
                                runOnUiThread(() -> {
                                    if (generation != openGeneration || isFinishing() || isDestroyed()) {
                                        return;
                                    }
                                    openDeploymentRoot(kind.deploymentRoot, url);
                                });
                                return;
                            }
                            if (kind != null && kind.space != null) {
                                new SpaceStore(MainActivity.this).setBootstrap(nextOrigin, kind.space);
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

    /**
     * Opens a deployment root page in the root overlay and leaves the Space
     * surface, since no Space is being shown.
     *
     * <p>The page the reader asked for is kept when it belongs to that root, so
     * a shared {@code /device}, {@code /reset}, or Console link still reaches
     * its own destination. Only an absent or unrelated page falls back to Your
     * Spaces.
     */
    void openDeploymentRoot(String rootOrigin, String pageUrl) {
        String normalizedRoot = SpaceBootstrap.normalizeRootOrigin(rootOrigin);
        if (normalizedRoot == null) {
            showChooser();
            return;
        }
        String page = SpaceBootstrap.resolveDeploymentRootPage(normalizedRoot, pageUrl);
        // No Space is being shown: settle any in-flight Space load so its
        // pending callbacks cannot reveal a page behind the Console.
        openGeneration++;
        leaveSpace();
        lastRequested = null;
        openRoot(normalizedRoot, page);
    }

    /**
     * Opens a page of a direct Space. The page is served by the Space's
     * loopback bridge, so the bridge starts first and the WebView loads the
     * same path under the bridge's origin once the gate cookie is in place.
     * The chooser stays visible until that first frame commits.
     */
    private void openDirectSpace(String peerPageUrl) {
        if (!directSession.available()) {
            showErrorNotice(R.string.direct_pair_unavailable);
            showChooser();
            return;
        }
        prepareSpaceLoad(peerPageUrl);
        directSession.open(peerPageUrl);
    }

    /** DirectSession.View: the bridge is up and its cookies are in the jar. */
    @Override
    public void loadBridgePage(BridgeInfo bridge, String pageUrl) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed() || space == null || local == null) return;
            if (!directSession.isBridgePage(pageUrl, bridge.peerOrigin()) || !spaceRequested) {
                directSession.leave();
                return;
            }
            loadSpaceInWebView(pageUrl, null);
        });
    }

    @Override
    public void bridgeFailed(String peerOrigin) {
        runOnUiThread(this::showError);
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
            removeExportListener();
            // A conversation belongs to the page being left behind.
            endVoiceCall();
            removeVoiceCallListener();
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
            endVoiceCall();
        }
        updateExportListenerForPage(url);
        updateVoiceCallListenerForPage(url);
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
            if (customTabsAuth != null) customTabsAuth.cancel();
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
            updateExportListenerForPage(url);
            updateVoiceCallListenerForPage(url);
            space.onResume();
            space.loadUrl(url);
            if (local != null) local.setVisibility(View.GONE);
            if (updater != null) updater.setSpaceVisible(true);
        });
    }

    /** Returns the active Space origin, or null. */
    String activeSpaceOrigin() {
        return new SpaceStore(this).spaces().activeOrigin();
    }

    /**
     * Registers the write-only export channel for exactly the page's Space
     * origin, before its document starts loading, or removes it when the page
     * is not a Space page.
     *
     * <p>The Capacitor WebView, the auth window, and the deployment root never
     * receive the object. The Space WebView's page is confined to the active
     * Space's origin by {@link SpaceWebViewClient}, and the listener also
     * accepts only main-frame messages whose exact source origin is the one
     * registered here.
     */
    private void updateExportListenerForPage(String url) {
        if (space != null && url != null && isSpaceAddress(url)) {
            attachExportListener(SpaceAddress.originOf(url));
        } else {
            removeExportListener();
        }
    }

    private void attachExportListener(String origin) {
        if (
            space == null ||
            origin == null ||
            !WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)
        ) {
            return;
        }
        if (origin.equals(exportOrigin)) return;
        removeExportListener();
        try {
            WebViewCompat.addWebMessageListener(
                space,
                ExportDownload.OBJECT_NAME,
                Collections.singleton(origin),
                this::onExportMessage
            );
            exportOrigin = origin;
        } catch (RuntimeException refused) {
            exportOrigin = null;
        }
    }

    private void removeExportListener() {
        String origin = exportOrigin;
        exportOrigin = null;
        if (origin == null || space == null) return;
        try {
            WebViewCompat.removeWebMessageListener(space, ExportDownload.OBJECT_NAME);
        } catch (RuntimeException ignored) {
            // A WebView without an injected object has nothing to remove.
        }
    }

    /**
     * Registers the write-only voice call channel under the same exact-origin
     * rule as the export channel: the page may only say that a conversation
     * started or ended ({@link VoiceCallSignal}); the shell never replies
     * through the object and never exposes {@code replyProxy} to the page.
     */
    private void updateVoiceCallListenerForPage(String url) {
        if (space != null && url != null && isSpaceAddress(url)) {
            attachVoiceCallListener(SpaceAddress.originOf(url));
        } else {
            removeVoiceCallListener();
        }
    }

    private void attachVoiceCallListener(String origin) {
        if (
            space == null ||
            origin == null ||
            !WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)
        ) {
            return;
        }
        if (origin.equals(voiceCallOrigin)) return;
        removeVoiceCallListener();
        try {
            WebViewCompat.addWebMessageListener(
                space,
                VoiceCallSignal.OBJECT_NAME,
                Collections.singleton(origin),
                this::onVoiceCallMessage
            );
            voiceCallOrigin = origin;
        } catch (RuntimeException refused) {
            voiceCallOrigin = null;
        }
    }

    private void removeVoiceCallListener() {
        String origin = voiceCallOrigin;
        voiceCallOrigin = null;
        if (origin == null || space == null) return;
        try {
            WebViewCompat.removeWebMessageListener(space, VoiceCallSignal.OBJECT_NAME);
        } catch (RuntimeException ignored) {
            // A WebView without an injected object has nothing to remove.
        }
    }

    private void onVoiceCallMessage(
        WebView view,
        WebMessageCompat message,
        Uri sourceOrigin,
        boolean isMainFrame,
        JavaScriptReplyProxy replyProxy
    ) {
        if (view != space || !isMainFrame || isFinishing() || isDestroyed()) return;
        if (message == null || message.getType() != WebMessageCompat.TYPE_STRING) return;
        String origin = sourceOrigin == null ? null : SpaceAddress.originOf(sourceOrigin.toString());
        if (origin == null || voiceCallOrigin == null || !origin.equals(voiceCallOrigin)) return;
        VoiceCallSignal.Event event;
        try {
            event = VoiceCallSignal.parse(message.getData());
        } catch (IllegalArgumentException ignored) {
            // Anything but the two signals changes nothing.
            return;
        }
        if (event == VoiceCallSignal.Event.ENDED) {
            endVoiceCall();
            return;
        }
        voiceCall.started();
        reconcileVoiceCallService();
    }

    /** Starts the keep-alive when a live conversation may have it right now; idempotent. */
    private void reconcileVoiceCallService() {
        voiceCall.microphonePermission(
            ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) ==
                PackageManager.PERMISSION_GRANTED
        );
        if (voiceCall.wantsService()) VoiceCallService.start(this);
    }

    /** The conversation ended: the page said so, navigated away, or the Space was left. */
    private void endVoiceCall() {
        VoiceCallService.stop();
        if (voiceCall.ended()) {
            // The app was paused with the conversation live and has not
            // resumed: apply what onPause skipped, now that nothing needs it.
            if (directSession != null) directSession.appBackground();
            if (space != null && space.getVisibility() != View.GONE) space.onPause();
        }
    }

    /** The notification's Hang up action: stop the keep-alive and tell the page to end it. */
    private void hangUpVoiceCall() {
        endVoiceCall();
        // The page's own ended signal arrives afterwards and finds nothing to do.
        if (space != null) space.evaluateJavascript(VoiceCallSignal.STOP_JS, null);
    }

    private void onExportMessage(
        WebView view,
        WebMessageCompat message,
        Uri sourceOrigin,
        boolean isMainFrame,
        JavaScriptReplyProxy replyProxy
    ) {
        if (view != space || !isMainFrame || isFinishing() || isDestroyed()) return;
        if (message == null || message.getType() != WebMessageCompat.TYPE_STRING) return;
        String origin = sourceOrigin == null ? null : SpaceAddress.originOf(sourceOrigin.toString());
        if (origin == null || exportOrigin == null || !origin.equals(exportOrigin)) return;
        String json = message.getData();
        if (json == null || json.length() > ExportDownload.MAX_MESSAGE_CHARS) {
            showErrorNotice(R.string.download_unsupported);
            return;
        }
        if (!hasStoragePermission()) {
            pendingExportMessage = json;
            requestStoragePermissionIfNeeded();
            return;
        }
        saveExportMessage(json);
    }

    CustomTabsAuth customTabsAuth() {
        return customTabsAuth;
    }

    /** The session that runs direct Spaces' bridges; null after onDestroy. */
    DirectSession directSession() {
        return directSession;
    }

    /** Starts a Chrome Custom Tabs OIDC sign-in handoff for the given provider. */
    void startCustomTabsOAuth(
        String rootOrigin,
        String provider,
        String targetUrl,
        boolean reloadRootOverlay
    ) {
        if (customTabsAuth == null) return;
        customTabsAuth.startOAuth(rootOrigin, provider, targetUrl, reloadRootOverlay);
    }

    /** Applies an approved Custom Tabs OIDC session by reloading the active surface. */
    void onCustomTabsOAuthApproved(String rootOrigin, String targetUrl, boolean reloadRootOverlay) {
        // The sign-in made this deployment's Host Session current; refresh its
        // Space catalog in the background so Your Spaces is ready next time.
        NehaSpacePlugin.syncCatalogInBackground(this);
        if (reloadRootOverlay && rootView != null) {
            rootView.reload();
            return;
        }
        String destination = targetUrl != null ? targetUrl : (rootOrigin + "/");
        SpaceAddress parsed;
        try {
            parsed = SpaceAddress.parse(destination);
        } catch (IllegalArgumentException invalid) {
            showChooser();
            return;
        }
        SpaceStore store = new SpaceStore(this);
        if (store.savedOrigin(parsed.origin()) == null) {
            try {
                if (!store.add(parsed.origin())) {
                    showErrorNotice(getString(R.string.error_space_limit, SpaceList.MAX_SPACES));
                    showChooser();
                    return;
                }
            } catch (IllegalArgumentException conflict) {
                showErrorNotice(R.string.error_hostname_conflict);
                showChooser();
                return;
            }
        } else {
            store.switchTo(parsed.origin());
        }
        openSpaceDirect(parsed.page(), true);
    }

    private void clearHandledIntent() {
        Intent cleared = new Intent(Intent.ACTION_MAIN);
        setIntent(cleared);
    }

    private boolean handleIncomingIntent(Intent intent) {
        if (intent == null) return false;
        final String pushOrigin;
        final String pushPath;
        final String action;
        final String dataString;
        final String mimeType;
        final String sharedText;
        final boolean voiceCallHangUp;
        try {
            pushOrigin = intent.getStringExtra(PushNotifications.EXTRA_PUSH_ORIGIN);
            pushPath = intent.getStringExtra(PushNotifications.EXTRA_PUSH_PATH);
            action = intent.getAction();
            dataString = Intent.ACTION_VIEW.equals(action) ? intent.getDataString() : null;
            mimeType = Intent.ACTION_SEND.equals(action) ? intent.getType() : null;
            sharedText = (Intent.ACTION_SEND.equals(action) && "text/plain".equals(mimeType))
                ? intent.getStringExtra(Intent.EXTRA_TEXT)
                : null;
            voiceCallHangUp = VoiceCallService.isHangUp(intent);
        } catch (RuntimeException ignored) {
            // Defend against BadParcelableException or poisoned extras from external intents.
            return false;
        }

        // 0. The voice call notification's Hang up action, recognised by its
        //    process-private token. A cold start still opens the saved Space
        //    below, as any other launch would.
        if (voiceCallHangUp) {
            intent.removeExtra(VoiceCallService.EXTRA_HANG_UP);
            hangUpVoiceCall();
        }

        // 1. UnifiedPush notification tap (internal extras; only trusted for saved Spaces).
        if (pushOrigin != null) {
            SpaceStore store = new SpaceStore(this);
            String saved = store.savedOrigin(pushOrigin);
            String target = saved == null
                ? null
                : PushPayload.resolveTargetUrl(saved, pushPath == null ? "/" : pushPath);
            if (saved != null && target != null) {
                store.switchTo(saved);
                openSpaceDirect(target, true);
                return true;
            }
            return false;
        }

        // 2. neha:// deep links (ACTION_VIEW).
        if (Intent.ACTION_VIEW.equals(action)) {
            DeepLink link = DeepLink.parseUri(dataString);
            if (link == null) return false;
            if (link.kind() == DeepLink.Kind.AUTH_DONE) {
                if (customTabsAuth != null) customTabsAuth.pokePoll();
                return true;
            }
            if (link.kind() == DeepLink.Kind.JOIN) {
                confirmAndRedeemJoin(link);
                return true;
            }
            if (link.kind() == DeepLink.Kind.OPEN) {
                handleDeepLinkOpen(link);
                return true;
            }
            if (link.kind() == DeepLink.Kind.DIRECT) {
                confirmDirectPair(link.code(), link.origin(), null);
                return true;
            }
            return false;
        }

        // 3. Shared HTTPS Space or invitation links, or a connect code
        //    (ACTION_SEND text/plain).
        if (Intent.ACTION_SEND.equals(action) && "text/plain".equals(mimeType)) {
            DeepLink link = DeepLink.parseSharedText(sharedText);
            if (link == null) return false;
            if (link.kind() == DeepLink.Kind.DIRECT) {
                confirmDirectPair(link.code(), link.origin(), null);
            } else {
                handleDeepLinkOpen(link);
            }
            return true;
        }

        return false;
    }

    private void handleDeepLinkOpen(DeepLink link) {
        SpaceStore store = new SpaceStore(this);
        SpaceList list = store.spaces();
        if (list.savedOrigin(link.origin()) != null) {
            store.switchTo(link.origin());
            openSpace(link.url());
            return;
        }
        // Only a Console entry path can name a deployment root. Any other
        // unknown address keeps the immediate confirmation below instead of
        // waiting on a probe that would leave the dialog late.
        if (!SpaceBootstrap.mayNameDeploymentRoot(link.url())) {
            confirmDeepLinkOpen(link);
            return;
        }
        // A deployment root is the Account's entry point, not a Space: a shared
        // link to one opens its Console in the root overlay and saves nothing.
        new Thread(
            () -> {
                String rootOrigin = NehaSpacePlugin.fetchDeploymentRoot(link.origin());
                runOnUiThread(() -> {
                    if (isFinishing() || isDestroyed()) return;
                    if (rootOrigin != null) {
                        openDeploymentRoot(rootOrigin, link.url());
                    } else {
                        confirmDeepLinkOpen(link);
                    }
                });
            },
            "neha-deeplink-root"
        ).start();
    }

    private void confirmDeepLinkOpen(DeepLink link) {
        SpaceStore store = new SpaceStore(this);
        SpaceList list = store.spaces();
        if (list.hasHostnameConflict(link.origin())) {
            showErrorNotice(R.string.error_hostname_conflict);
            return;
        }
        if (list.origins().size() >= SpaceList.MAX_SPACES) {
            showErrorNotice(getString(R.string.error_space_limit, SpaceList.MAX_SPACES));
            return;
        }
        dismissDeepLinkDialog();
        AlertDialog dialog = new AlertDialog.Builder(
            this,
            androidx.appcompat.R.style.Theme_AppCompat_DayNight_Dialog
        )
            .setTitle(R.string.deeplink_open_title)
            .setMessage(getString(R.string.deeplink_open_message, link.origin()))
            .setPositiveButton(R.string.deeplink_confirm_open, (ignored, which) -> {
                SpaceStore confirmStore = new SpaceStore(this);
                try {
                    if (!confirmStore.add(link.origin())) {
                        showErrorNotice(
                            getString(R.string.error_space_limit, SpaceList.MAX_SPACES)
                        );
                        return;
                    }
                } catch (IllegalArgumentException conflict) {
                    showErrorNotice(R.string.error_hostname_conflict);
                    return;
                }
                openSpace(link.url());
            })
            .setNegativeButton(R.string.action_cancel, null)
            .create();
        deepLinkDialog = dialog;
        dialog.show();
    }

    private void confirmAndRedeemJoin(DeepLink link) {
        dismissDeepLinkDialog();
        AlertDialog dialog = new AlertDialog.Builder(
            this,
            androidx.appcompat.R.style.Theme_AppCompat_DayNight_Dialog
        )
            .setTitle(R.string.deeplink_join_title)
            .setMessage(getString(R.string.deeplink_join_message, link.origin()))
            .setPositiveButton(R.string.deeplink_confirm_join, (ignored, which) -> redeemJoin(link))
            .setNegativeButton(R.string.action_cancel, null)
            .create();
        deepLinkDialog = dialog;
        dialog.show();
    }

    private void redeemJoin(DeepLink link) {
        new Thread(
            () -> {
                HttpURLConnection conn = null;
                String redeemedUrl = null;
                List<String> hostCookies = Collections.emptyList();
                try {
                    byte[] body = DeepLink.buildRedeemRequestBody(link.code())
                        .getBytes(StandardCharsets.UTF_8);
                    conn = (HttpURLConnection) new URL(
                        link.origin() + Endpoints.Host.SPACE_INVITATIONS_DESKTOP_REDEEM
                    ).openConnection();
                    conn.setRequestMethod("POST");
                    conn.setInstanceFollowRedirects(false);
                    conn.setConnectTimeout(8000);
                    conn.setReadTimeout(8000);
                    conn.setRequestProperty("Accept", "application/json");
                    conn.setRequestProperty("Content-Type", "application/json");
                    conn.setDoOutput(true);
                    conn.setFixedLengthStreamingMode(body.length);
                    try (OutputStream out = conn.getOutputStream()) {
                        out.write(body);
                    }
                    int status = conn.getResponseCode();
                    if (status >= 200 && status < 300) {
                        List<String> setCookies = new ArrayList<>();
                        Map<String, List<String>> headers = conn.getHeaderFields();
                        if (headers != null) {
                            for (Map.Entry<String, List<String>> entry : headers.entrySet()) {
                                if (
                                    entry.getKey() != null
                                        && entry.getKey().equalsIgnoreCase("Set-Cookie")
                                        && entry.getValue() != null
                                ) {
                                    setCookies.addAll(entry.getValue());
                                }
                            }
                        }
                        hostCookies = OidcHandoff.extractHostSetCookies(setCookies);
                        try (InputStream in = conn.getInputStream()) {
                            ByteArrayOutputStream out = new ByteArrayOutputStream();
                            byte[] buf = new byte[2048];
                            int total = 0;
                            int read;
                            while ((read = in.read(buf)) != -1) {
                                total += read;
                                if (total > 16 * 1024) break;
                                out.write(buf, 0, read);
                            }
                            if (total <= 16 * 1024) {
                                String responseBody =
                                    new String(out.toByteArray(), StandardCharsets.UTF_8);
                                redeemedUrl =
                                    DeepLink.parseRedeemResponseUrl(link.origin(), responseBody);
                                if (redeemedUrl == null) {
                                    String customCandidate =
                                        DeepLink.parseCustomRedeemResponseUrl(
                                            link.origin(),
                                            responseBody
                                        );
                                    String customOrigin =
                                        customCandidate == null
                                            ? null
                                            : SpaceAddress.originOf(customCandidate);
                                    SpaceBootstrap attested =
                                        customOrigin == null
                                            ? null
                                            : NehaSpacePlugin.fetchBootstrap(customOrigin);
                                    String normalizedLinkRoot =
                                        SpaceBootstrap.normalizeRootOrigin(link.origin());
                                    if (
                                        attested != null
                                            && attested.isSubdomain()
                                            && attested.isCustomDomain()
                                            && normalizedLinkRoot != null
                                            && normalizedLinkRoot.equals(
                                                SpaceBootstrap.normalizeRootOrigin(
                                                    attested.rootOrigin()
                                                )
                                            )
                                    ) {
                                        redeemedUrl = customCandidate;
                                    }
                                }
                            }
                        }
                    }
                } catch (IOException | RuntimeException ignored) {
                    redeemedUrl = null;
                } finally {
                    if (conn != null) conn.disconnect();
                }

                String finalUrl = redeemedUrl;
                List<String> finalCookies = hostCookies;
                if (finalUrl == null) {
                    showErrorNotice(R.string.deeplink_join_failed);
                    return;
                }
                String targetOrigin = SpaceAddress.originOf(finalUrl);
                SpaceBootstrap bootstrap = targetOrigin == null
                    ? null
                    : NehaSpacePlugin.fetchBootstrap(targetOrigin);

                runOnUiThread(() -> {
                    if (isFinishing() || isDestroyed() || targetOrigin == null) return;
                    // Validate and persist the Space BEFORE writing Host cookies
                    // so a refused space limit or hostname conflict never leaves
                    // cookies behind in Android's CookieManager.
                    SpaceStore store = new SpaceStore(this);
                    try {
                        if (!store.saveSpaceWithBootstrap(targetOrigin, bootstrap)) {
                            showErrorNotice(
                                getString(R.string.error_space_limit, SpaceList.MAX_SPACES)
                            );
                            return;
                        }
                    } catch (IllegalArgumentException conflict) {
                        showErrorNotice(R.string.error_hostname_conflict);
                        return;
                    }

                    CookieManager cookies = CookieManager.getInstance();
                    for (String header : finalCookies) {
                        cookies.setCookie(link.origin(), header);
                    }
                    cookies.flush();
                    NehaSpacePlugin.syncCatalogInBackground(this);

                    openSpaceDirect(finalUrl, false);
                });
            },
            "neha-deeplink-redeem"
        ).start();
    }

    private void dismissDeepLinkDialog() {
        AlertDialog dialog = deepLinkDialog;
        deepLinkDialog = null;
        if (dialog != null) dialog.dismiss();
    }

    /**
     * Asks the user, in the shell's own words, before this device pairs with
     * the Space a connect code names. The code is single-use and carries no
     * name of its own, so the dialog names the Space by the web host of a
     * mixed link when there is one, and never shows a transport term.
     */
    void confirmDirectPair(String code, String webOrigin, DirectSession.PairCallback callback) {
        dismissDirectPairDialog();
        if (!directSession.available()) {
            if (callback != null) {
                callback.refused(R.string.direct_pair_unavailable);
            } else {
                showErrorNotice(R.string.direct_pair_unavailable);
            }
            return;
        }
        if (ConnectCode.isComputerPair(code)) {
            if (callback != null) {
                callback.refused(R.string.direct_pair_computer_code);
            } else {
                showErrorNotice(R.string.direct_pair_computer_code);
            }
            return;
        }
        String message = webOrigin == null
            ? getString(R.string.direct_pair_message)
            : getString(R.string.direct_pair_message_named, SpaceAddress.labelOf(webOrigin));
        AlertDialog dialog = new AlertDialog.Builder(
            this,
            androidx.appcompat.R.style.Theme_AppCompat_DayNight_Dialog
        )
            .setTitle(R.string.direct_pair_title)
            .setMessage(message)
            .setPositiveButton(R.string.direct_pair_confirm, (ignored, which) -> pairDirect(code, callback))
            .setNegativeButton(R.string.action_cancel, null)
            .setOnCancelListener(ignored -> {
                if (callback != null) callback.cancelled();
            })
            .create();
        directPairDialog = dialog;
        dialog.show();
    }

    private void pairDirect(String code, DirectSession.PairCallback callback) {
        directSession.pair(
            code,
            new DirectSession.PairCallback() {
                @Override
                public void paired(String peerOrigin, String displayName) {
                    if (isFinishing() || isDestroyed()) return;
                    if (!saveDirectSpace(peerOrigin, displayName)) return;
                    if (callback != null) callback.paired(peerOrigin, displayName);
                    openSpaceDirect(peerOrigin + "/", false);
                }

                @Override
                public void cancelled() {
                    if (callback != null) callback.cancelled();
                }

                @Override
                public void refused(int messageRes) {
                    if (callback != null) {
                        callback.refused(messageRes);
                    } else {
                        showErrorNotice(messageRes);
                    }
                }
            }
        );
    }

    /**
     * Saves a freshly paired Space under its canonical origin before it is
     * opened. A refused limit or conflict drops the pairing record with it,
     * so no credential outlives its Space on this device.
     */
    private boolean saveDirectSpace(String peerOrigin, String displayName) {
        SpaceStore store = new SpaceStore(this);
        try {
            if (!store.add(peerOrigin)) {
                showErrorNotice(getString(R.string.error_space_limit, SpaceList.MAX_SPACES));
                store.forgetDirectRecord(peerOrigin);
                return false;
            }
        } catch (IllegalArgumentException conflict) {
            showErrorNotice(R.string.error_hostname_conflict);
            store.forgetDirectRecord(peerOrigin);
            return false;
        }
        if (!store.setDirect(peerOrigin, displayName)) {
            store.forget(peerOrigin);
            store.forgetDirectRecord(peerOrigin);
            showErrorNotice(R.string.direct_pair_failed);
            return false;
        }
        return true;
    }

    private void dismissDirectPairDialog() {
        AlertDialog dialog = directPairDialog;
        directPairDialog = null;
        if (dialog != null) {
            dialog.setOnCancelListener(null);
            dialog.dismiss();
        }
    }

    /**
     * Surfaces a native shell failure as a persistent, user-dismissed dialog
     * rather than an auto-dismissing toast so recovery instructions stay
     * readable.
     */
    void showErrorNotice(int messageRes) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            showErrorDialogOnUi(getString(messageRes));
        });
    }

    void showErrorNotice(CharSequence message) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            showErrorDialogOnUi(message);
        });
    }

    private void showErrorDialogOnUi(CharSequence message) {
        dismissErrorDialog();
        AlertDialog dialog = new AlertDialog.Builder(
            this,
            androidx.appcompat.R.style.Theme_AppCompat_DayNight_Dialog
        )
            .setMessage(message)
            .setPositiveButton(R.string.action_close, null)
            .create();
        dialog.setOnDismissListener(ignored -> {
            if (errorDialog == dialog) errorDialog = null;
        });
        errorDialog = dialog;
        dialog.show();
    }

    private void dismissErrorDialog() {
        AlertDialog dialog = errorDialog;
        errorDialog = null;
        if (dialog != null) dialog.dismiss();
    }

    /** Returns the active Space's validated deployment root origin, or null. */
    String activeRootOrigin() {
        SpaceList list = new SpaceStore(this).spaces();
        String active = list.activeOrigin();
        if (active == null) return null;
        SpaceBootstrap bootstrap = list.bootstrapOf(active);
        if (bootstrap == null || !bootstrap.isSubdomain()) return null;
        String rootOrigin = bootstrap.rootOrigin();
        if (SpaceBootstrap.isDirectSubdomainOf(active, rootOrigin)) return rootOrigin;
        if (bootstrap.isCustomDomain() && SpaceBootstrap.isCustomSpaceOrigin(active, rootOrigin)) {
            return rootOrigin;
        }
        return null;
    }

    /** Returns verified custom Space origins currently saved under {@code rootOrigin}. */
    java.util.Set<String> knownCustomOrigins(String rootOrigin) {
        java.util.Set<String> origins = new java.util.HashSet<>();
        String normalizedRoot = SpaceBootstrap.normalizeRootOrigin(rootOrigin);
        if (normalizedRoot == null) return origins;
        SpaceList list = new SpaceStore(this).spaces();
        for (String origin : list.origins()) {
            SpaceBootstrap info = list.bootstrapOf(origin);
            if (
                info != null
                    && info.isSubdomain()
                    && info.isCustomDomain()
                    && normalizedRoot.equals(SpaceBootstrap.normalizeRootOrigin(info.rootOrigin()))
                    && SpaceBootstrap.isCustomSpaceOrigin(origin, normalizedRoot)
            ) {
                origins.add(origin);
            }
        }
        return origins;
    }

    /** Mutually attests a newly discovered custom-domain handoff with both origins before opening it. */
    void verifyAndOpenCustomRootHandoff(
        String rootOrigin,
        SpaceBootstrap.Handoff candidate,
        Uri fallbackUri
    ) {
        String normalizedRoot = SpaceBootstrap.normalizeRootOrigin(rootOrigin);
        if (normalizedRoot == null || candidate == null) {
            runOnUiThread(() -> openExternal(fallbackUri));
            return;
        }
        new Thread(
            () -> {
                SpaceBootstrap attested = NehaSpacePlugin.fetchBootstrap(candidate.origin());
                boolean verified =
                    attested != null
                        && attested.isSubdomain()
                        && attested.isCustomDomain()
                        && normalizedRoot.equals(
                            SpaceBootstrap.normalizeRootOrigin(attested.rootOrigin())
                        );
                if (verified) {
                    openRootHandoff(normalizedRoot, candidate);
                } else {
                    runOnUiThread(() -> openExternal(fallbackUri));
                }
            },
            "neha-verify-custom-domain"
        ).start();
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
            if (voiceCall.isCallActive()) hangUpVoiceCall();
            if (space != null && space.getVisibility() != View.GONE) space.onPause();
            if (updater != null) updater.setSpaceVisible(false);

            FrameLayout layer = new FrameLayout(this);
            layer.setBackgroundColor(surfaceGroundColor());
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
            view.setBackgroundColor(surfaceGroundColor());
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
            applySurfaceTheme();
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
            normalizedRoot,
            handoff.isCustomDomain()
        );
        if (metadata == null) return;

        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed() || space == null || local == null) return;
            closeRoot();
            closeAuth();
            CookieManager.getInstance().flush();

            SpaceStore store = new SpaceStore(this);
            SpaceList savedSpaces = store.spaces();
            String activeOrigin = savedSpaces.activeOrigin();
            String handoffOrigin = handoff.origin();
            if (handoff.isCustomDomain() && savedSpaces.contains(handoffOrigin)) {
                SpaceBootstrap existing = savedSpaces.bootstrapOf(handoffOrigin);
                boolean ownedHere =
                    !savedSpaces.isDirect(handoffOrigin)
                        && existing != null
                        && existing.isSubdomain()
                        && normalizedRoot.equals(
                            SpaceBootstrap.normalizeRootOrigin(existing.rootOrigin())
                        );
                if (!ownedHere) {
                    showError();
                    return;
                }
            }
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
            // The root handoff proves a fresh Host Session; refresh the
            // deployment's catalog so the chooser lists the Account's Spaces.
            NehaSpacePlugin.syncCatalogInBackground(this);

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
        // A direct Space answers under its running bridge's origin.
        if (directSession.isBridgePage(url, origin)) return true;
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
        removeExportListener();
        endVoiceCall();
        removeVoiceCallListener();
        denyAllMediaPermissions();
        if (directSession != null) directSession.leave();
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
        // A new document ends the previous page's voice conversation, whose
        // script can no longer say so itself.
        endVoiceCall();
        pendingSpaceUrl = url;
        String origin = new SpaceStore(this).spaces().activeOrigin();
        if (directSession.isBridgePage(url, origin)) {
            // Remembered under the canonical origin, so a restart of the
            // bridge (and a new port) reopens the same page.
            lastSpaceUrl = directSession.toPeerUrl(url);
        } else if (origin != null && SpaceAddress.sameOrigin(url, origin) && !SpaceBootstrap.isHandoffPath(url)) {
            // Keep the address the load was asked for until it succeeds: an
            // initial invitation that fails must be retried with its path and
            // fragment intact, not replaced by the Space root. Never retain a
            // one-time /__auth handoff URL.
            lastSpaceUrl = url;
        } else if (origin != null && SpaceAddress.canonicalLocalRedirect(origin, url)) {
            // A local Space redirected its bare loopback host to its stable
            // neha-<hash>.localhost origin. The document that already began
            // loading cannot receive the object under an exact-origin rule and
            // falls back to data: links; update the channel to the canonical
            // origin now so the next navigation gets it without a reload.
            String canonical = SpaceAddress.originOf(url);
            if (canonical != null) {
                attachExportListener(canonical);
                attachVoiceCallListener(canonical);
            }
        }
    }

    void onSpacePageFinished(String url) {
        if (!isPendingSpace(url)) return;
        SpaceStore store = new SpaceStore(this);
        String origin = store.spaces().activeOrigin();
        if (origin == null) return;
        if (directSession.isBridgePage(url, origin)) {
            String peerPage = directSession.toPeerUrl(url);
            lastRequested = peerPage;
            lastSpaceUrl = peerPage;
            directSession.notePage(url);
            UnifiedPushManager.Transport pushTransport = UnifiedPushManager.bridgeTransport(
                directSession.bridgeForOrigin(origin),
                directSession.cookieHeaderForOrigin(origin)
            );
            UnifiedPushManager.syncSessionIfNeeded(this, origin, pushTransport);
            BuiltInPushManager.syncSessionIfNeeded(this, origin, pushTransport);
            return;
        }
        if (SpaceAddress.sameOrigin(url, origin)) {
            lastRequested = origin;
            lastSpaceUrl = SpaceBootstrap.isHandoffPath(url) ? origin + "/" : url;
            UnifiedPushManager.syncSessionIfNeeded(this, origin);
            BuiltInPushManager.syncSessionIfNeeded(this, origin);
            SpaceList list = store.spaces();
            SpaceBootstrap bootstrap = list.bootstrapOf(origin);
            if (SpaceBootstrap.isConsolePage(origin, bootstrap, url)) {
                // A SingleOrigin Hosted Console signed the User in inside the
                // Space WebView; refresh the deployment catalog for chooser.
                NehaSpacePlugin.syncCatalogInBackground(this);
            }
            return;
        }
        if (SpaceAddress.canonicalLocalRedirect(origin, url)) {
            String canonical = SpaceAddress.originOf(url);
            if (canonical != null) {
                if (store.replaceOrigin(origin, canonical)) lastRequested = canonical;
                lastSpaceUrl = url;
                attachExportListener(canonical);
                attachVoiceCallListener(canonical);
                UnifiedPushManager.syncSessionIfNeeded(this, canonical);
                BuiltInPushManager.syncSessionIfNeeded(this, canonical);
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
        } else if (directSession.isDirect(target)) {
            // The page comes back through the bridge, never from its stale
            // port directly.
            openSpaceDirect(target, true);
        } else {
            spaceRequested = true;
            pendingSpaceUrl = target;
            updateExportListenerForPage(target);
            updateVoiceCallListenerForPage(target);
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
            layer.setBackgroundColor(surfaceGroundColor());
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
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) settings.setSafeBrowsingEnabled(true);
            CookieManager.getInstance().setAcceptThirdPartyCookies(view, false);
            view.setBackgroundColor(surfaceGroundColor());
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
            close.setText(R.string.action_close);
            close.setAllCaps(false);
            close.setElevation(dp(6));
            FrameLayout.LayoutParams closeParams = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            );
            closeParams.gravity = Gravity.TOP | Gravity.END;
            closeParams.setMargins(0, dp(12), dp(12), 0);
            close.setOnClickListener(ignored -> closeAuth());
            layer.addView(close, closeParams);

            ViewCompat.setOnApplyWindowInsetsListener(
                layer,
                (container, insets) -> {
                    Insets bars = insets.getInsets(
                        WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout()
                    );
                    container.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                    // Capacitor's SystemBars listener on the DecorView already
                    // insets the keyboard and leaves IME insets flowing; this
                    // layer only takes the system bars and cutout, so the IME
                    // stays untouched instead of being padded twice.
                    return new WindowInsetsCompat.Builder(insets)
                        .setInsets(
                            WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout(),
                            Insets.of(0, 0, 0, 0)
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
            authLayer = layer;
            auth = view;
            authClose = close;
            applySurfaceTheme();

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
        authClose = null;
        if (view != null) view.stopLoading();
        if (layer != null && layer.getParent() instanceof ViewGroup) {
            ((ViewGroup) layer.getParent()).removeView(layer);
        }
        if (view != null) view.destroy();
    }

    boolean showFileChooser(ValueCallback<Uri[]> callback, WebChromeClient.FileChooserParams params) {
        if (callback == null) return false;
        cancelPendingFileChooser();
        if (
            fileChooserLauncher == null ||
            singleFileChooserLauncher == null ||
            takePictureLauncher == null ||
            cameraPermissionLauncher == null
        ) {
            callback.onReceiveValue(null);
            return true;
        }
        pendingFileChooser = callback;
        fileChooserMultiple =
            params != null &&
            params.getMode() == WebChromeClient.FileChooserParams.MODE_OPEN_MULTIPLE;
        if (params != null && params.isCaptureEnabled()) {
            pendingFileChooserCapture = true;
            pendingCaptureFile = createCaptureFile();
            pendingCaptureUri = pendingCaptureFile == null ? null : captureUri(pendingCaptureFile);
            pendingCaptureFile = pendingCaptureUri == null ? null : pendingCaptureFile;
            if (pendingCaptureUri == null) {
                failPendingFileChooser(R.string.camera_unavailable);
                return true;
            }
            if (
                ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) !=
                PackageManager.PERMISSION_GRANTED
            ) {
                try {
                    cameraPermissionLauncher.launch(Manifest.permission.CAMERA);
                } catch (RuntimeException refused) {
                    failPendingFileChooser(R.string.camera_unavailable);
                }
                return true;
            }
            launchCapture();
            return true;
        }
        String[] types = parseAcceptedTypes(params == null ? null : params.getAcceptTypes());
        try {
            if (fileChooserMultiple) {
                fileChooserLauncher.launch(types);
            } else {
                singleFileChooserLauncher.launch(types);
            }
        } catch (RuntimeException refused) {
            cancelPendingFileChooser();
        }
        return true;
    }

    private void deliverFileChooserResult(List<Uri> uris) {
        ValueCallback<Uri[]> callback = pendingFileChooser;
        boolean multiple = fileChooserMultiple;
        pendingFileChooser = null;
        fileChooserMultiple = false;
        pendingFileChooserCapture = false;
        if (callback == null) return;
        if (uris == null || uris.isEmpty()) {
            callback.onReceiveValue(null);
            return;
        }
        List<Uri> chosen = new ArrayList<>(uris);
        if (!multiple) chosen = chosen.subList(0, 1);
        callback.onReceiveValue(chosen.toArray(new Uri[0]));
    }

    private void onTakePictureResult(boolean success) {
        ValueCallback<Uri[]> callback = pendingFileChooser;
        Uri capture = pendingCaptureUri;
        File captureFile = pendingCaptureFile;
        pendingFileChooser = null;
        pendingFileChooserCapture = false;
        pendingCaptureUri = null;
        pendingCaptureFile = null;
        boolean hasPhoto =
            captureFile != null && captureFile.exists() && captureFile.length() > 0;
        if (callback != null && capture != null && (success || hasPhoto)) {
            callback.onReceiveValue(new Uri[] { capture });
            return;
        }
        deleteCaptureFile(captureFile);
        if (callback != null) callback.onReceiveValue(null);
    }

    private void onCameraPermissionResult(boolean granted) {
        if (!pendingFileChooserCapture || pendingFileChooser == null) return;
        if (granted) {
            launchCapture();
        } else {
            failPendingFileChooser(R.string.file_chooser_camera_permission_denied);
        }
    }

    private void launchCapture() {
        Uri capture = pendingCaptureUri;
        if (capture == null) {
            failPendingFileChooser(R.string.camera_unavailable);
            return;
        }
        try {
            takePictureLauncher.launch(capture);
        } catch (RuntimeException refused) {
            failPendingFileChooser(R.string.camera_unavailable);
        }
    }

    private void failPendingFileChooser(int messageRes) {
        ValueCallback<Uri[]> callback = pendingFileChooser;
        File captureFile = pendingCaptureFile;
        pendingFileChooser = null;
        fileChooserMultiple = false;
        pendingFileChooserCapture = false;
        pendingCaptureFile = null;
        pendingCaptureUri = null;
        deleteCaptureFile(captureFile);
        if (callback != null) callback.onReceiveValue(null);
        showErrorNotice(messageRes);
    }

    private void cancelPendingFileChooser() {
        ValueCallback<Uri[]> callback = pendingFileChooser;
        File captureFile = pendingCaptureFile;
        pendingFileChooser = null;
        fileChooserMultiple = false;
        pendingFileChooserCapture = false;
        pendingCaptureFile = null;
        pendingCaptureUri = null;
        deleteCaptureFile(captureFile);
        if (callback != null) callback.onReceiveValue(null);
    }

    private void deleteCaptureFile(File file) {
        if (file != null && file.exists()) {
            //noinspection ResultOfMethodCallIgnored
            file.delete();
        }
    }

    private File createCaptureFile() {
        File directory = new File(getCacheDir(), "captures");
        if (!directory.exists() && !directory.mkdirs()) return null;
        File file = new File(directory, "capture-" + System.currentTimeMillis() + ".jpg");
        try {
            if (!file.createNewFile()) return null;
        } catch (IOException refused) {
            return null;
        }
        return file;
    }

    private Uri captureUri(File file) {
        try {
            return FileProvider.getUriForFile(this, getPackageName() + ".fileprovider", file);
        } catch (IllegalArgumentException refused) {
            deleteCaptureFile(file);
            return null;
        }
    }

    private String[] parseAcceptedTypes(String[] accepted) {
        List<String> types = new ArrayList<>();
        if (accepted != null) {
            for (String entry : accepted) {
                if (entry == null) continue;
                for (String raw : entry.split(",")) {
                    String token = raw.trim();
                    if (token.isEmpty()) continue;
                    String mime;
                    if (token.contains("/")) {
                        if (token.startsWith("/") || token.endsWith("/")) {
                            return new String[] { "*/*" };
                        }
                        mime = token.toLowerCase(Locale.ROOT);
                    } else {
                        String extension = token.startsWith(".") ? token.substring(1) : token;
                        if (extension.isEmpty()) return new String[] { "*/*" };
                        mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(
                            extension.toLowerCase(Locale.ROOT)
                        );
                        if (mime == null || mime.isEmpty()) return new String[] { "*/*" };
                    }
                    if (!types.contains(mime)) types.add(mime);
                }
            }
        }
        if (types.isEmpty()) types.add("*/*");
        return types.toArray(new String[0]);
    }

    void requestMediaPermission(PermissionRequest request) {
        if (request == null) return;
        runOnUiThread(() -> handleMediaPermissionRequest(request));
    }

    private void handleMediaPermissionRequest(PermissionRequest request) {
        if (isFinishing() || isDestroyed()) {
            denyPermission(request);
            return;
        }
        Uri originUri = request.getOrigin();
        String origin = originUri == null ? null : originUri.toString();
        String[] resources = request.getResources();
        if (!MediaPermissionPolicy.allows(origin, resources, this::isSpaceAddress)) {
            denyPermission(request);
            return;
        }
        if (awaitingMediaPermission != null) {
            // Android's system prompt belongs to the earlier request; a new
            // request must not inherit its result.
            denyPermission(request);
            return;
        }
        denyPendingMediaPermission();
        pendingMediaPermission = request;
        pendingMediaResources = resources;
        showMediaPermissionDialog(origin, resources);
    }

    void cancelMediaPermissionRequest(PermissionRequest request) {
        runOnUiThread(
            () -> {
                if (request == null) return;
                if (request == pendingMediaPermission) {
                    denyPendingMediaPermission();
                } else if (request == awaitingMediaPermission) {
                    denyAwaitingMediaPermission();
                }
            }
        );
    }

    private void showMediaPermissionDialog(String origin, String[] resources) {
        String host = SpaceAddress.labelOf(origin);
        String directName = directSession.displayName(origin);
        if (directName != null && !directName.isEmpty()) host = directName;
        if (host == null || host.isEmpty()) host = origin;
        AlertDialog.Builder builder = new AlertDialog.Builder(
            this,
            androidx.appcompat.R.style.Theme_AppCompat_DayNight_Dialog
        );
        builder.setTitle(R.string.media_permission_title);
        builder.setMessage(
            getString(R.string.media_permission_message, host, mediaAccessLabel(resources))
        );
        builder.setPositiveButton(
            R.string.media_permission_allow,
            (dialog, which) -> allowPendingMediaPermission()
        );
        builder.setNegativeButton(
            R.string.media_permission_deny,
            (dialog, which) -> denyPendingMediaPermission()
        );
        builder.setOnCancelListener(ignored -> denyPendingMediaPermission());
        AlertDialog dialog = builder.create();
        mediaPermissionDialog = dialog;
        dialog.show();
    }

    private String mediaAccessLabel(String[] resources) {
        boolean camera = false;
        boolean microphone = false;
        for (String resource : resources) {
            if (MediaPermissionPolicy.RESOURCE_VIDEO_CAPTURE.equals(resource)) {
                camera = true;
            } else if (MediaPermissionPolicy.RESOURCE_AUDIO_CAPTURE.equals(resource)) {
                microphone = true;
            }
        }
        if (camera && microphone) return getString(R.string.media_permission_camera_microphone);
        if (microphone) return getString(R.string.media_permission_microphone);
        return getString(R.string.media_permission_camera);
    }

    private void allowPendingMediaPermission() {
        PermissionRequest request = pendingMediaPermission;
        String[] resources = pendingMediaResources;
        pendingMediaPermission = null;
        pendingMediaResources = null;
        dismissMediaPermissionDialog();
        if (request == null || resources == null) return;
        List<String> missing = new ArrayList<>();
        for (String resource : resources) {
            String permission = mediaPermissionFor(resource);
            if (permission == null) continue;
            if (
                ContextCompat.checkSelfPermission(this, permission) !=
                PackageManager.PERMISSION_GRANTED &&
                !missing.contains(permission)
            ) {
                missing.add(permission);
            }
        }
        if (missing.isEmpty()) {
            grantAllowedMediaResources(request, resources);
            return;
        }
        awaitingMediaPermission = request;
        awaitingMediaResources = resources;
        if (mediaPermissionLauncher == null) {
            denyAwaitingMediaPermission();
            return;
        }
        try {
            mediaPermissionLauncher.launch(missing.toArray(new String[0]));
        } catch (RuntimeException refused) {
            denyAwaitingMediaPermission();
        }
    }

    private void onMediaSystemPermissionsResult() {
        PermissionRequest request = awaitingMediaPermission;
        String[] resources = awaitingMediaResources;
        awaitingMediaPermission = null;
        awaitingMediaResources = null;
        if (request == null || resources == null) return;
        grantAllowedMediaResources(request, resources);
    }

    private void grantAllowedMediaResources(PermissionRequest request, String[] resources) {
        List<String> granted = new ArrayList<>();
        for (String resource : resources) {
            String permission = mediaPermissionFor(resource);
            if (
                permission != null &&
                ContextCompat.checkSelfPermission(this, permission) ==
                PackageManager.PERMISSION_GRANTED
            ) {
                granted.add(resource);
            }
        }
        if (granted.isEmpty()) {
            denyPermission(request);
            return;
        }
        try {
            request.grant(granted.toArray(new String[0]));
        } catch (RuntimeException ignored) {
            // The WebView may have released the request while Android asked.
        }
        // A voice conversation that opened before the microphone was allowed
        // may have its keep-alive now.
        reconcileVoiceCallService();
    }

    private static String mediaPermissionFor(String resource) {
        if (MediaPermissionPolicy.RESOURCE_VIDEO_CAPTURE.equals(resource)) {
            return Manifest.permission.CAMERA;
        }
        if (MediaPermissionPolicy.RESOURCE_AUDIO_CAPTURE.equals(resource)) {
            return Manifest.permission.RECORD_AUDIO;
        }
        return null;
    }

    private void denyPendingMediaPermission() {
        PermissionRequest request = pendingMediaPermission;
        pendingMediaPermission = null;
        pendingMediaResources = null;
        dismissMediaPermissionDialog();
        if (request != null) denyPermission(request);
    }

    private void denyAwaitingMediaPermission() {
        PermissionRequest request = awaitingMediaPermission;
        awaitingMediaPermission = null;
        awaitingMediaResources = null;
        if (request != null) denyPermission(request);
    }

    private void denyAllMediaPermissions() {
        denyAwaitingMediaPermission();
        denyPendingMediaPermission();
    }

    private void dismissMediaPermissionDialog() {
        AlertDialog dialog = mediaPermissionDialog;
        mediaPermissionDialog = null;
        if (dialog != null) {
            dialog.setOnCancelListener(null);
            dialog.dismiss();
        }
    }

    private static void denyPermission(PermissionRequest request) {
        try {
            request.deny();
        } catch (RuntimeException ignored) {
            // The WebView already released the request.
        }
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
     * the page and the endpoint expects the signed-in session. A file from a
     * direct Space cannot go that way: the system DownloadManager would have
     * to carry the bridge gate, so the shell streams it itself.
     */
    private void download(
        String url,
        String userAgent,
        String contentDisposition,
        String mimeType,
        long contentLength
    ) {
        if (url == null) return;
        String scheme = schemeOf(url);
        if (!scheme.equals("data") && !scheme.equals("http") && !scheme.equals("https")) {
            showErrorNotice(R.string.download_unsupported);
            return;
        }
        if (!hasStoragePermission()) {
            pendingDownloadUrl = url;
            pendingDownloadUserAgent = userAgent;
            pendingDownloadContentDisposition = contentDisposition;
            pendingDownloadMimeType = mimeType;
            requestStoragePermissionIfNeeded();
            return;
        }
        proceedDownload(url, userAgent, contentDisposition, mimeType);
    }

    private static String schemeOf(String url) {
        String scheme = Uri.parse(url).getScheme();
        return scheme == null ? "" : scheme.toLowerCase(Locale.ROOT);
    }

    /** Routes one download to the handler its address allows. */
    private void proceedDownload(
        String url,
        String userAgent,
        String contentDisposition,
        String mimeType
    ) {
        if (schemeOf(url).equals("data")) {
            saveDataLink(url, contentDisposition);
        } else if (BridgeGate.isBridgeOrigin(SpaceAddress.originOf(url))) {
            // A direct download never falls back to DownloadManager, even if
            // the bridge stopped while a storage permission prompt was open.
            startBridgeDownload(url, userAgent, contentDisposition, mimeType);
        } else {
            enqueueDownload(url, userAgent, contentDisposition, mimeType);
        }
    }

    private boolean hasStoragePermission() {
        return Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q
            || ContextCompat.checkSelfPermission(this, Manifest.permission.WRITE_EXTERNAL_STORAGE)
                == PackageManager.PERMISSION_GRANTED;
    }

    private void requestStoragePermissionIfNeeded() {
        if (storagePermissionPending) return;
        storagePermissionPending = true;
        requestPermissions(
            new String[] { Manifest.permission.WRITE_EXTERNAL_STORAGE },
            DOWNLOAD_PERMISSION
        );
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, @NonNull String[] permissions, @NonNull int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode != DOWNLOAD_PERMISSION) return;
        storagePermissionPending = false;
        boolean granted = grantResults.length > 0 && grantResults[0] == PackageManager.PERMISSION_GRANTED;
        String exportMessage = pendingExportMessage;
        pendingExportMessage = null;
        String url = pendingDownloadUrl;
        String userAgent = pendingDownloadUserAgent;
        String contentDisposition = pendingDownloadContentDisposition;
        String mimeType = pendingDownloadMimeType;
        pendingDownloadUrl = null;
        pendingDownloadUserAgent = null;
        pendingDownloadContentDisposition = null;
        pendingDownloadMimeType = null;
        if (!granted) {
            if (exportMessage != null || url != null) {
                showErrorNotice(R.string.download_storage_permission);
            }
            return;
        }
        if (exportMessage != null) saveExportMessage(exportMessage);
        if (url != null) proceedDownload(url, userAgent, contentDisposition, mimeType);
    }

    /**
     * Streams a direct Space's file through its bridge into Downloads. The
     * gate and the session cookies go to the loopback port in the request the
     * shell writes itself; they are never handed to a system service.
     */
    private void startBridgeDownload(
        String url,
        String userAgent,
        String contentDisposition,
        String mimeType
    ) {
        BridgeInfo bridge = directSession.bridgeFor(url);
        String cookie = directSession.cookieHeaderFor(url);
        if (bridge == null || cookie == null) {
            showErrorNotice(R.string.download_unsupported);
            return;
        }
        directDownload.start(
            bridge,
            cookie,
            url,
            userAgent,
            contentDisposition,
            mimeType,
            new DirectDownload.Listener() {
                @Override
                public void onStarted(String fileName) {
                    if (!isFinishing() && !isDestroyed()) {
                        Toast.makeText(MainActivity.this, getString(R.string.download_started, fileName), Toast.LENGTH_SHORT).show();
                    }
                }

                @Override
                public void onSaved(String fileName) {
                    if (!isFinishing() && !isDestroyed()) {
                        Toast.makeText(MainActivity.this, getString(R.string.download_saved, fileName), Toast.LENGTH_SHORT).show();
                    }
                }

                @Override
                public void onFailed() {
                    showErrorNotice(R.string.download_failed);
                }
            }
        );
    }

    private void enqueueDownload(String url, String userAgent, String contentDisposition, String mimeType) {
        if (url == null) return;
        String name = DownloadName.fromContentDisposition(contentDisposition);
        if (name == null) name = URLUtil.guessFileName(url, contentDisposition, mimeType);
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
            Toast.makeText(this, getString(R.string.download_started, name), Toast.LENGTH_SHORT).show();
        } catch (RuntimeException refused) {
            showErrorNotice(R.string.download_unsupported);
        }
    }

    /**
     * Decodes and saves a data: link off the main thread.
     *
     * <p>Images keep going to the system gallery under Pictures/Neha so other
     * apps' image pickers see them. Small non-image links go to Downloads,
     * like the export channel's files.
     */
    private void saveDataLink(String url, String contentDisposition) {
        new Thread(
            () -> {
                String mimeType = ExportDownload.dataUrlMimeType(url);
                if (mimeType != null && mimeType.startsWith("image/")) {
                    saveImageDataLink(url, contentDisposition);
                    return;
                }
                ExportDownload.Export export;
                try {
                    String headerName = DownloadName.fromContentDisposition(contentDisposition);
                    export = ExportDownload.decodeDataUrl(
                        url,
                        headerName,
                        System.currentTimeMillis()
                    );
                } catch (IllegalArgumentException refused) {
                    showErrorNotice(R.string.download_unsupported);
                    return;
                }
                saveExportAndNotify(export);
            },
            "neha-data-download"
        ).start();
    }

    private void saveImageDataLink(String url, String contentDisposition) {
        DataImageDownload.Image image;
        try {
            image = DataImageDownload.decode(url);
        } catch (IllegalArgumentException refused) {
            showErrorNotice(R.string.download_unsupported);
            return;
        }
        String named = ExportDownload.dataUrlName(url);
        if (named == null) named = DownloadName.fromContentDisposition(contentDisposition);
        String fileName = image.fileNameFor(named, System.currentTimeMillis());
        try {
            saveImageToGallery(image, fileName);
        } catch (IOException | RuntimeException failed) {
            showErrorNotice(R.string.image_save_failed);
            return;
        }
        runOnUiThread(
            () -> {
                if (isFinishing() || isDestroyed()) return;
                Toast.makeText(
                    this,
                    getString(R.string.image_saved, fileName),
                    Toast.LENGTH_SHORT
                ).show();
            }
        );
    }

    /**
     * Decodes the write-only export channel's JSON message off the main
     * thread. The shell reads only filename, mimeType, and base64; every one
     * must be a JSON string, and the decoded file must pass the allowlist,
     * size, and filename rules in {@link ExportDownload}.
     */
    private void saveExportMessage(String json) {
        new Thread(
            () -> {
                ExportDownload.Export export;
                try {
                    JSONObject message = new JSONObject(json);
                    String filename = message.getString("filename");
                    String mimeType = message.getString("mimeType");
                    String base64 = message.getString("base64");
                    export = ExportDownload.message(
                        filename,
                        mimeType,
                        base64,
                        System.currentTimeMillis()
                    );
                } catch (JSONException | IllegalArgumentException refused) {
                    showErrorNotice(R.string.download_unsupported);
                    return;
                }
                saveExportAndNotify(export);
            },
            "neha-export-download"
        ).start();
    }

    private void saveExportAndNotify(ExportDownload.Export export) {
        try {
            saveExport(export);
        } catch (IOException | RuntimeException failed) {
            showErrorNotice(R.string.download_failed);
            return;
        }
        runOnUiThread(
            () -> {
                if (isFinishing() || isDestroyed()) return;
                Toast.makeText(
                    this,
                    getString(R.string.download_saved, export.fileName),
                    Toast.LENGTH_SHORT
                ).show();
            }
        );
    }

    private void saveExport(ExportDownload.Export export) throws IOException {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            saveExportToMediaStore(export);
        } else {
            saveExportToDownloadsDirectory(export);
        }
    }

    @RequiresApi(Build.VERSION_CODES.Q)
    private void saveExportToMediaStore(ExportDownload.Export export) throws IOException {
        saveBytesToMediaStore(
            MediaStore.Downloads.EXTERNAL_CONTENT_URI,
            Environment.DIRECTORY_DOWNLOADS,
            export.fileName,
            export.mimeType,
            export.bytes
        );
    }

    @SuppressWarnings("deprecation")
    private void saveExportToDownloadsDirectory(ExportDownload.Export export) throws IOException {
        File directory = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS);
        if (!directory.exists() && !directory.mkdirs()) {
            throw new IOException("Could not open the Downloads folder");
        }
        File target = DirectDownload.uniqueFile(directory, export.fileName);
        boolean complete = false;
        try (FileOutputStream output = new FileOutputStream(target)) {
            output.write(export.bytes);
            output.flush();
            complete = true;
        } finally {
            if (!complete && target.exists() && !target.delete()) {
                target.deleteOnExit();
            }
        }
        MediaScannerConnection.scanFile(
            getApplicationContext(),
            new String[] { target.getAbsolutePath() },
            new String[] { export.mimeType },
            null
        );
    }

    private void saveImageToGallery(DataImageDownload.Image image, String fileName) throws IOException {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            saveImageToMediaStore(image, fileName);
        } else {
            saveImageToPicturesDirectory(image, fileName);
        }
    }

    @RequiresApi(Build.VERSION_CODES.Q)
    private void saveImageToMediaStore(DataImageDownload.Image image, String fileName) throws IOException {
        saveBytesToMediaStore(
            MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
            Environment.DIRECTORY_PICTURES + "/" + IMAGE_ALBUM,
            fileName,
            image.mimeType,
            image.bytes
        );
    }

    @RequiresApi(Build.VERSION_CODES.Q)
    private void saveBytesToMediaStore(
        Uri collection,
        String relativePath,
        String fileName,
        String mimeType,
        byte[] bytes
    ) throws IOException {
        ContentValues values = new ContentValues();
        values.put(MediaStore.MediaColumns.DISPLAY_NAME, fileName);
        values.put(MediaStore.MediaColumns.MIME_TYPE, mimeType);
        values.put(MediaStore.MediaColumns.RELATIVE_PATH, relativePath);
        values.put(MediaStore.MediaColumns.IS_PENDING, 1);
        ContentResolver resolver = getContentResolver();
        Uri item = resolver.insert(collection, values);
        if (item == null) throw new IOException("MediaStore refused the entry");
        boolean complete = false;
        try {
            try (OutputStream output = resolver.openOutputStream(item)) {
                if (output == null) throw new IOException("MediaStore refused the stream");
                output.write(bytes);
                output.flush();
            }
            ContentValues published = new ContentValues();
            published.put(MediaStore.MediaColumns.IS_PENDING, 0);
            if (resolver.update(item, published, null, null) <= 0) {
                throw new IOException("MediaStore refused to publish");
            }
            complete = true;
        } finally {
            if (!complete) {
                try {
                    resolver.delete(item, null, null);
                } catch (RuntimeException ignored) {
                    // A failed pending row is removed on a best-effort basis.
                }
            }
        }
    }

    @SuppressWarnings("deprecation")
    private void saveImageToPicturesDirectory(DataImageDownload.Image image, String fileName) throws IOException {
        File pictures = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_PICTURES);
        File album = new File(pictures, IMAGE_ALBUM);
        if (!album.exists() && !album.mkdirs()) {
            throw new IOException("Could not create the pictures album");
        }
        File target = new File(album, fileName);
        boolean complete = false;
        try (FileOutputStream output = new FileOutputStream(target)) {
            output.write(image.bytes);
            output.flush();
            complete = true;
        } finally {
            if (!complete && target.exists()) {
                //noinspection ResultOfMethodCallIgnored
                target.delete();
            }
        }
        MediaScannerConnection.scanFile(
            getApplicationContext(),
            new String[] { target.getAbsolutePath() },
            new String[] { image.mimeType },
            null
        );
    }
}
