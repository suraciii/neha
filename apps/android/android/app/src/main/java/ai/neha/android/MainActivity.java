package ai.neha.android;

import android.Manifest;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.res.ColorStateList;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Message;
import android.os.SystemClock;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.CookieManager;
import android.webkit.PermissionRequest;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebView;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import androidx.activity.EdgeToEdge;
import androidx.activity.OnBackPressedCallback;
import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.annotation.NonNull;
import androidx.appcompat.app.AlertDialog;
import androidx.core.content.ContextCompat;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsControllerCompat;
import androidx.webkit.JavaScriptReplyProxy;
import androidx.webkit.WebMessageCompat;
import androidx.webkit.WebViewCompat;
import androidx.webkit.WebViewFeature;
import com.getcapacitor.BridgeActivity;
import java.util.Collections;
import java.util.Map;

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

    // Reads the resolved page theme and the page's computed --safe-top value.
    // The shell evaluates this on the visible top-level WebView; the page gets
    // no native bridge. The result is a JSON string wrapped by the WebView.
    private static final String THEME_PROBE_JS =
        "(function(){try{" +
        "var r=document.documentElement;" +
        "var s=window.getComputedStyle(r);" +
        "return JSON.stringify({" +
        "theme:r.getAttribute('data-theme')||''," +
        "safeTop:s.getPropertyValue('--safe-top').trim()" +
        "});" +
        "}catch(e){return '';}})()";

    private static final long THEME_PROBE_INTERVAL_MS = 500L;
    private static final long SAFE_TOP_PROBE_DELAY_MS = 120L;
    private static final long SAFE_TOP_RECHECK_DELAY_MS = 150L;

    private WebView local;
    private WebView space;
    private AppUpdater updater;
    private CustomTabsAuth customTabsAuth;
    private AlertDialog directPairDialog;
    private AlertDialog errorDialog;
    private DirectSession directSession;
    private DirectDownload directDownload;
    private DeepLinkCoordinator deepLinks;
    private FileChooserCoordinator fileChooser;
    private MediaPermissionCoordinator mediaPermissions;
    private SpaceDownloadCoordinator downloads;
    /** The exact origin currently allowed to use the write-only export channel, or null. */
    private String exportOrigin;
    /** The exact origin currently allowed to use the write-only voice call channel, or null. */
    private String voiceCallOrigin;
    /** The live voice conversation the page reported, and what onPause defers for it. */
    private final VoiceCallLifecycle voiceCall = new VoiceCallLifecycle();
    private final VoiceCallService.HangUpListener voiceCallHangUpListener = this::hangUpVoiceCall;
    private Runnable pendingVoiceHangUp;
    private int voiceCallGeneration;
    private FrameLayout authLayer;
    private WebView auth;
    private Button authClose;
    /** Whether the auth window is hidden while the system browser finishes an MCP sign-in. */
    private boolean authHiddenForMcpBrowser;
    private FrameLayout rootLayer;
    private WebView rootView;
    private int rootHandoffGeneration;
    private LinearLayout spaceShell;
    private final SpaceTopReleaseGate spaceTopGate = new SpaceTopReleaseGate();
    private long spaceSafeTopProbeNotBeforeMs;
    private int spaceDocumentGeneration;
    private boolean spacePageFinished;
    private SurfaceThemePolicy.ResolvedTheme spaceTheme = SurfaceThemePolicy.ResolvedTheme.UNKNOWN;
    private SurfaceThemePolicy.ResolvedTheme rootTheme = SurfaceThemePolicy.ResolvedTheme.UNKNOWN;
    private SurfaceThemePolicy.ResolvedTheme authTheme = SurfaceThemePolicy.ResolvedTheme.UNKNOWN;
    private boolean resumed;
    private boolean destroyed;
    private final Handler themeHandler = new Handler(Looper.getMainLooper());
    private final Runnable themeProbeTick = new Runnable() {
        @Override
        public void run() {
            if (!resumed || destroyed || isFinishing() || isDestroyed()) return;
            WebView target = visibleRemoteWebView();
            if (target == null) return;
            probeTheme(target, false);
            themeHandler.postDelayed(this, THEME_PROBE_INTERVAL_MS);
        }
    };
    private final Runnable safeTopProbeTask = new Runnable() {
        @Override
        public void run() {
            spaceSafeTopProbeNotBeforeMs = 0;
            if (!resumed || destroyed || isFinishing() || isDestroyed()) return;
            if (space != null && visibleRemoteWebView() == space) {
                probeTheme(space, true);
            }
        }
    };
    private final Runnable applyWindowSurfaceTask = new Runnable() {
        @Override
        public void run() {
            if (destroyed || isFinishing() || isDestroyed()) return;
            applyWindowSurface();
        }
    };
    private int openGeneration;
    private boolean spaceCommitted;
    private String committedSpaceUrl;
    private boolean spaceRequested;
    private String pendingSpaceUrl;
    private String lastRequested;
    private String lastSpaceUrl;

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
        VoiceCallService.setHangUpListener(voiceCallHangUpListener);

        deepLinks = new DeepLinkCoordinator(this);
        fileChooser = new FileChooserCoordinator(this);
        mediaPermissions = new MediaPermissionCoordinator(this);
        downloads = new SpaceDownloadCoordinator(this);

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
        // Every launcher is registered here, before the Activity reaches
        // STARTED; a launcher created later would throw when a WebView asks.
        ActivityResultLauncher<String[]> fileChooserLauncher = registerForActivityResult(
            new ActivityResultContracts.OpenMultipleDocuments(),
            uris -> fileChooser.deliverFileChooserResult(uris)
        );
        ActivityResultLauncher<String[]> singleFileChooserLauncher = registerForActivityResult(
            new ActivityResultContracts.OpenDocument(),
            uri -> fileChooser.deliverFileChooserResult(
                uri == null ? null : Collections.singletonList(uri)
            )
        );
        ActivityResultLauncher<Uri> takePictureLauncher = registerForActivityResult(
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
            success -> fileChooser.onTakePictureResult(success)
        );
        ActivityResultLauncher<String> cameraPermissionLauncher = registerForActivityResult(
            new ActivityResultContracts.RequestPermission(),
            granted -> fileChooser.onCameraPermissionResult(granted)
        );
        ActivityResultLauncher<String[]> mediaPermissionLauncher = registerForActivityResult(
            new ActivityResultContracts.RequestMultiplePermissions(),
            results -> mediaPermissions.onSystemPermissionsResult()
        );
        fileChooser.attachLaunchers(
            fileChooserLauncher,
            singleFileChooserLauncher,
            takePictureLauncher,
            cameraPermissionLauncher
        );
        mediaPermissions.attachLauncher(mediaPermissionLauncher);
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
        resumed = false;
        themeHandler.removeCallbacks(themeProbeTick);
        cancelSafeTopProbe();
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
        resumed = true;
        voiceCall.appForeground();
        reconcileVoiceCallService();
        if (directSession != null) directSession.appForeground();
        if (space != null && spaceRequested && space.getVisibility() != View.GONE && rootView == null) {
            space.onResume();
        }
        if (authHiddenForMcpBrowser && auth != null) {
            closeAuth();
        } else if (auth != null) {
            auth.onResume();
        }
        if (rootView != null) rootView.onResume();
        if (updater != null) updater.onResume();
        if (customTabsAuth != null) customTabsAuth.pokePoll();
        updateSpaceTopReleaseSupport();
        refreshVisibleTheme();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        if (spaceShell != null) ViewCompat.requestApplyInsets(spaceShell);
        refreshVisibleTheme();
        if (updater != null) updater.onConfigurationChanged();
    }

    @Override
    public void onDestroy() {
        destroyed = true;
        resumed = false;
        themeHandler.removeCallbacks(themeProbeTick);
        cancelSafeTopProbe();
        themeHandler.removeCallbacks(applyWindowSurfaceTask);
        openGeneration++;
        rootHandoffGeneration++;
        if (fileChooser != null) fileChooser.cancelPending();
        if (mediaPermissions != null) mediaPermissions.dismissAll();
        if (deepLinks != null) deepLinks.dismiss();
        dismissDirectPairDialog();
        dismissErrorDialog();
        removeExportListener();
        removeVoiceCallListener();
        cancelPendingVoiceHangUp();
        VoiceCallService.clearHangUpListener(voiceCallHangUpListener);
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

    private int surfaceGroundColor(boolean dark) {
        return dark ? 0xFF0A0A0A : Color.WHITE;
    }

    private int surfaceGroundColor() {
        return surfaceGroundColor(isNightMode());
    }

    private SurfaceThemePolicy.ResolvedTheme visiblePageTheme() {
        if (authVisible()) return authTheme;
        if (rootView != null) return rootTheme;
        if (
            space != null &&
            spaceShell != null &&
            spaceShell.getVisibility() == View.VISIBLE &&
            space.getVisibility() == View.VISIBLE
        ) {
            return spaceTheme;
        }
        return SurfaceThemePolicy.ResolvedTheme.UNKNOWN;
    }

    private boolean darkFor(SurfaceThemePolicy.ResolvedTheme theme) {
        return !SurfaceThemePolicy.lightSystemBarIcons(theme, isNightMode());
    }

    private void applyWindowSurface() {
        boolean lightIcons = SurfaceThemePolicy.lightSystemBarIcons(
            visiblePageTheme(),
            isNightMode()
        );
        int ground = surfaceGroundColor(!lightIcons);
        if (getWindow() == null) return;
        View decor = getWindow().getDecorView();
        if (decor == null) return;
        decor.setBackgroundColor(ground);
        WindowInsetsControllerCompat controller = WindowCompat.getInsetsController(getWindow(), decor);
        if (controller != null) {
            controller.setAppearanceLightStatusBars(lightIcons);
            controller.setAppearanceLightNavigationBars(lightIcons);
        }
    }

    /**
     * Re-applies the window background and icon appearance after Capacitor's
     * SystemBars plugin posts its own system-theme style on start and on
     * configuration changes.
     */
    private void applyWindowSurfaceDeferred() {
        themeHandler.removeCallbacks(applyWindowSurfaceTask);
        themeHandler.post(applyWindowSurfaceTask);
    }

    /**
     * Applies the shell's light or dark surface. Each surface follows its own
     * resolved page theme (falling back to the device theme before a page
     * reports one), and the window's status/navigation icon appearance follows
     * the visible top-level page so a manually chosen page theme keeps the
     * system icons readable.
     */
    private void applySurfaceTheme() {
        if (local != null) local.setBackgroundColor(surfaceGroundColor(isNightMode()));
        int spaceGround = surfaceGroundColor(darkFor(spaceTheme));
        if (spaceShell != null) spaceShell.setBackgroundColor(spaceGround);
        if (space != null) space.setBackgroundColor(spaceGround);
        int rootGround = surfaceGroundColor(darkFor(rootTheme));
        if (rootLayer != null) rootLayer.setBackgroundColor(rootGround);
        if (rootView != null) rootView.setBackgroundColor(rootGround);
        boolean authDark = darkFor(authTheme);
        int authGround = surfaceGroundColor(authDark);
        if (authLayer != null) authLayer.setBackgroundColor(authGround);
        if (auth != null) auth.setBackgroundColor(authGround);
        if (authClose != null) {
            authClose.setTextColor(authDark ? 0xFFF5F5F5 : 0xFF0A0A0A);
            authClose.setBackgroundColor(authDark ? 0xFF1A1A1A : Color.WHITE);
        }
        applyWindowSurface();
        applyWindowSurfaceDeferred();
    }

    private WebView visibleRemoteWebView() {
        if (authVisible()) return auth;
        if (rootView != null) return rootView;
        if (
            space != null &&
            spaceShell != null &&
            spaceShell.getVisibility() == View.VISIBLE &&
            space.getVisibility() == View.VISIBLE
        ) {
            return space;
        }
        return null;
    }

    /** Whether the temporary auth window is shown, not parked behind the system browser. */
    private boolean authVisible() {
        return auth != null && !authHiddenForMcpBrowser;
    }

    private void refreshVisibleTheme() {
        if (destroyed || isFinishing() || isDestroyed()) return;
        applySurfaceTheme();
        if (!resumed) return;
        WebView target = visibleRemoteWebView();
        if (target == null) {
            themeHandler.removeCallbacks(themeProbeTick);
            return;
        }
        probeTheme(target, false);
        scheduleThemeProbe();
    }

    private void scheduleThemeProbe() {
        themeHandler.removeCallbacks(themeProbeTick);
        if (!resumed || destroyed) return;
        themeHandler.postDelayed(themeProbeTick, THEME_PROBE_INTERVAL_MS);
    }

    private void scheduleSafeTopProbe(long delayMs) {
        themeHandler.removeCallbacks(safeTopProbeTask);
        spaceSafeTopProbeNotBeforeMs = SystemClock.uptimeMillis() + delayMs;
        themeHandler.postDelayed(safeTopProbeTask, delayMs);
    }

    private void cancelSafeTopProbe() {
        themeHandler.removeCallbacks(safeTopProbeTask);
        spaceSafeTopProbeNotBeforeMs = 0;
    }

    private void probeTheme(WebView target, boolean force) {
        if (target == null || destroyed || isFinishing() || isDestroyed()) return;
        int documentGeneration = -1;
        int insetGeneration = -1;
        if (target == space) {
            if (!spaceRequested) return;
            if (
                !force &&
                spaceTopGate.isReleaseActive() &&
                SystemClock.uptimeMillis() < spaceSafeTopProbeNotBeforeMs
            ) {
                return;
            }
            documentGeneration = spaceDocumentGeneration;
            insetGeneration = spaceTopGate.generation();
        }
        final int expectedDocumentGeneration = documentGeneration;
        final int expectedInsetGeneration = insetGeneration;
        target.evaluateJavascript(
            THEME_PROBE_JS,
            result -> onThemeProbeResult(
                target,
                expectedDocumentGeneration,
                expectedInsetGeneration,
                result
            )
        );
    }

    private void onThemeProbeResult(
        WebView target,
        int expectedDocumentGeneration,
        int expectedInsetGeneration,
        String result
    ) {
        if (destroyed || isFinishing() || isDestroyed()) return;
        SurfaceThemePolicy.PageProbe probe = SurfaceThemePolicy.parseProbeResult(result);
        if (target == space) {
            if (
                space == null ||
                !spaceRequested ||
                expectedDocumentGeneration != spaceDocumentGeneration
            ) {
                return;
            }
            onSpaceThemeProbe(expectedInsetGeneration, probe);
        } else if (target == rootView) {
            if (probe == null) return;
            if (rootTheme != probe.theme) {
                rootTheme = probe.theme;
                applySurfaceTheme();
            }
        } else if (target == auth) {
            if (probe == null) return;
            if (authTheme != probe.theme) {
                authTheme = probe.theme;
                applySurfaceTheme();
            }
        }
    }

    private void onSpaceThemeProbe(
        int expectedInsetGeneration,
        SurfaceThemePolicy.PageProbe probe
    ) {
        if (!spaceTopGate.isCurrentGeneration(expectedInsetGeneration)) return;
        boolean themeChanged = probe != null && spaceTheme != probe.theme;
        if (probe != null) spaceTheme = probe.theme;
        SpaceTopReleaseGate.Action action = spaceTopGate.onProbe(
            expectedInsetGeneration,
            probe,
            spacePageFinished
        );
        handleSpaceTopAction(action);
        if (themeChanged) applySurfaceTheme();
    }

    private void handleSpaceTopAction(SpaceTopReleaseGate.Action action) {
        switch (action) {
            case ENABLE_RELEASE:
                cancelSafeTopProbe();
                if (spaceShell != null) ViewCompat.requestApplyInsets(spaceShell);
                break;
            case SCHEDULE_RECHECK:
                scheduleSafeTopProbe(SAFE_TOP_RECHECK_DELAY_MS);
                break;
            case FALLBACK:
                cancelSafeTopProbe();
                if (spaceShell != null) ViewCompat.requestApplyInsets(spaceShell);
                break;
            case NONE:
            default:
                break;
        }
    }

    private boolean supportsSpaceTopRelease() {
        try {
            PackageInfo info = WebViewCompat.getCurrentWebViewPackage(this);
            return info != null && SpaceInsetPolicy.supportsSpaceTopRelease(info.versionName);
        } catch (RuntimeException unavailable) {
            return false;
        }
    }

    private void updateSpaceTopReleaseSupport() {
        boolean supported = supportsSpaceTopRelease();
        if (!spaceTopGate.setSupported(supported)) return;
        if (!supported) cancelSafeTopProbe();
        if (spaceShell != null) ViewCompat.requestApplyInsets(spaceShell);
    }

    private void configureLocalWebView() {
        if (local == null) return;
        CookieManager cookies = CookieManager.getInstance();
        cookies.setAcceptCookie(true);
        cookies.setAcceptThirdPartyCookies(local, false);
    }

    private void createSpaceWebView() {
        space = new WebView(this);
        MainActivityWebViews.configure(this, space, MainActivityWebViews.Role.SPACE, surfaceGroundColor());
        space.setWebViewClient(new SpaceWebViewClient(this));
        space.setWebChromeClient(new SpaceWebChromeClient(this));
        space.setDownloadListener(downloads::download);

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
        Button later = quietBannerButton(getString(R.string.update_not_now_symbol));
        later.setContentDescription(getString(R.string.update_not_now));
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
        // callback when it later becomes visible.
        shell.setVisibility(View.INVISIBLE);
        spaceTopGate.setSupported(supportsSpaceTopRelease());
        MainActivityWebViews.applySpaceSystemBarInsets(
            shell,
            new MainActivityWebViews.SpaceInsetSource() {
                @Override
                public boolean releaseTop() {
                    return spaceTopGate.isReleaseActive();
                }

                @Override
                public boolean bannerVisible() {
                    return banner.getVisibility() == View.VISIBLE;
                }

                @Override
                public int bannerBlockHeightPx() {
                    if (banner.getVisibility() != View.VISIBLE) return 0;
                    int bannerHeight = banner.getHeight() > 0 ? banner.getHeight() : dp(44);
                    int dividerHeight = divider.getVisibility() == View.VISIBLE
                        ? (divider.getHeight() > 0 ? divider.getHeight() : dp(1))
                        : 0;
                    return bannerHeight + dividerHeight;
                }

                @Override
                public int shellTopInWindowPx() {
                    if (!shell.isLaidOut()) return 0;
                    int[] location = new int[2];
                    shell.getLocationInWindow(location);
                    return Math.max(0, location[1]);
                }

                @Override
                public void onTopInset(int topInsetPx) {
                    if (!spaceTopGate.noteTopInset(topInsetPx)) return;
                    cancelSafeTopProbe();
                    if (topInsetPx > 0 && spaceTopGate.isReleaseActive() && space != null) {
                        scheduleSafeTopProbe(SAFE_TOP_PROBE_DELAY_MS);
                    }
                }
            }
        );
        ViewCompat.requestApplyInsets(shell);
        space.setVisibility(View.INVISIBLE);
        space.addOnLayoutChangeListener(
            (view, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom) -> {
                if (top != oldTop) ViewCompat.requestApplyInsets(shell);
            }
        );
        updater = new AppUpdater(this, shell, banner, divider, bannerText, update, later);
    }

    private Button quietBannerButton(String label) {
        Button button = new Button(this);
        button.setText(label);
        button.setAllCaps(false);
        button.setTextSize(13);
        button.setMinWidth(dp(44));
        button.setMinimumWidth(dp(44));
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
            runOnUiThread(() -> rootHandoffGeneration++);
            customTabsAuth.maybeStartInvite(url, () -> openSpaceDirect(url, discoverBootstrap));
            return;
        }
        openSpaceDirect(url, discoverBootstrap);
    }

    void openSpaceDirect(String url, boolean discoverBootstrap) {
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
        refreshVisibleTheme();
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
        refreshVisibleTheme();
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
            refreshVisibleTheme();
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
            refreshVisibleTheme();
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
            if (spaceShell != null) ViewCompat.requestApplyInsets(spaceShell);
            refreshVisibleTheme();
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
        cancelPendingVoiceHangUp();
        voiceCallGeneration++;
        voiceCall.started();
        reconcileVoiceCallService();
    }

    /** Starts the keep-alive when a live conversation may have it right now; idempotent. */
    void reconcileVoiceCallService() {
        voiceCall.microphonePermission(
            ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) ==
                PackageManager.PERMISSION_GRANTED
        );
        if (voiceCall.wantsService()) VoiceCallService.start(this);
    }

    /** Cancels any pending deferred hang-up callback from an earlier voice call. */
    private void cancelPendingVoiceHangUp() {
        Runnable pending = pendingVoiceHangUp;
        pendingVoiceHangUp = null;
        if (pending != null && space != null) space.removeCallbacks(pending);
    }

    /** The conversation ended: the page said so, navigated away, or the Space was left. */
    private void endVoiceCall() {
        cancelPendingVoiceHangUp();
        voiceCallGeneration++;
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
        cancelPendingVoiceHangUp();
        VoiceCallService.stop();
        if (space == null || isDestroyed()) {
            endVoiceCall();
            return;
        }
        // Tell the page to stop its live session before applying any deferred
        // WebView onPause(), so STOP_JS runs promptly even while backgrounded.
        // Guard both the JS callback and the 500 ms fallback with the call
        // generation so a stale hang-up can never terminate a newer call.
        final int generation = voiceCallGeneration;
        final Runnable finish = () -> {
            if (isDestroyed() || voiceCallGeneration != generation) return;
            pendingVoiceHangUp = null;
            endVoiceCall();
        };
        pendingVoiceHangUp = finish;
        space.postDelayed(finish, 500L);
        space.evaluateJavascript(
            VoiceCallSignal.STOP_JS,
            ignored -> {
                if (isDestroyed() || voiceCallGeneration != generation) return;
                endVoiceCall();
            }
        );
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
        if (downloads != null) downloads.saveExportMessage(json);
    }

    CustomTabsAuth customTabsAuth() {
        return customTabsAuth;
    }

    /** The session that runs direct Spaces' bridges; null after onDestroy. */
    DirectSession directSession() {
        return directSession;
    }

    /** The bridge downloader; null after onDestroy. */
    DirectDownload directDownload() {
        return directDownload;
    }

    /** Starts a Chrome Custom Tabs OIDC sign-in handoff for the given provider. */
    void startCustomTabsOAuth(
        String rootOrigin,
        String provider,
        String targetUrl,
        boolean reloadRootOverlay
    ) {
        if (customTabsAuth == null) return;
        runOnUiThread(() -> rootHandoffGeneration++);
        customTabsAuth.startOAuth(rootOrigin, provider, targetUrl, reloadRootOverlay);
    }

    /** Opens a ticketed MCP sign-in bind URL in Chrome Custom Tabs or the system browser. */
    boolean startMcpSignInInBrowser(String url) {
        return CustomTabsAuth.openCustomTabOrBrowser(this, url);
    }

    /**
     * Hides the temporary auth window while the system browser finishes the
     * MCP sign-in. The hidden window stays alive so the page's popup is not
     * reported closed while the flow is still polling.
     */
    void hideAuthForMcpBrowser() {
        runOnUiThread(() -> {
            if (auth == null || authLayer == null) return;
            authHiddenForMcpBrowser = true;
            authLayer.setVisibility(View.GONE);
            refreshVisibleTheme();
        });
    }

    /** Handles the fixed zero-secret {@code neha://auth-done} return from the browser. */
    void onAuthDone() {
        if (customTabsAuth != null) customTabsAuth.pokePoll();
        closeAuth();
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
        try {
            pushOrigin = intent.getStringExtra(PushNotifications.EXTRA_PUSH_ORIGIN);
            pushPath = intent.getStringExtra(PushNotifications.EXTRA_PUSH_PATH);
            action = intent.getAction();
            dataString = Intent.ACTION_VIEW.equals(action) ? intent.getDataString() : null;
            mimeType = Intent.ACTION_SEND.equals(action) ? intent.getType() : null;
            sharedText = (Intent.ACTION_SEND.equals(action) && "text/plain".equals(mimeType))
                ? intent.getStringExtra(Intent.EXTRA_TEXT)
                : null;
        } catch (RuntimeException ignored) {
            // Defend against BadParcelableException or poisoned extras from external intents.
            return false;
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
            return deepLinks != null && deepLinks.handleViewIntent(dataString);
        }

        // 3. Shared HTTPS Space or invitation links, or a connect code
        //    (ACTION_SEND text/plain).
        if (Intent.ACTION_SEND.equals(action) && "text/plain".equals(mimeType)) {
            return deepLinks != null && deepLinks.handleSharedText(sharedText);
        }

        return false;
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
        return SpaceNavigationPolicy.activeRootOrigin(new SpaceStore(this).spaces());
    }

    /** Returns verified custom Space origins currently saved under {@code rootOrigin}. */
    java.util.Set<String> knownCustomOrigins(String rootOrigin) {
        return new SpaceStore(this).spaces().customDomainOriginsForRoot(rootOrigin);
    }

    /** Mutually attests a newly discovered custom-domain handoff with both origins before opening it. */
    void verifyAndOpenCustomRootHandoff(
        String rootOrigin,
        SpaceBootstrap.Handoff candidate,
        Uri fallbackUri
    ) {
        final int generation = ++rootHandoffGeneration;
        String normalizedRoot = SpaceBootstrap.normalizeRootOrigin(rootOrigin);
        if (normalizedRoot == null || candidate == null) {
            runOnUiThread(() -> {
                if (generation != rootHandoffGeneration || isFinishing() || isDestroyed()) return;
                openExternal(fallbackUri);
            });
            return;
        }
        new Thread(
            () -> {
                SpaceBootstrap attested = NehaSpacePlugin.fetchBootstrap(candidate.origin());
                boolean verified = SpaceNavigationPolicy.isAttestedCustomDomain(
                    attested,
                    normalizedRoot
                );
                runOnUiThread(() -> {
                    if (generation != rootHandoffGeneration || isFinishing() || isDestroyed()) {
                        return;
                    }
                    if (verified) {
                        openRootHandoff(normalizedRoot, candidate);
                    } else {
                        openExternal(fallbackUri);
                    }
                });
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
            rootHandoffGeneration++;
            closeAuth();
            closeRoot();
            if (voiceCall.isCallActive()) hangUpVoiceCall();
            if (space != null && space.getVisibility() != View.GONE) space.onPause();
            if (updater != null) updater.setSpaceVisible(false);

            rootTheme = SurfaceThemePolicy.ResolvedTheme.UNKNOWN;
            FrameLayout layer = new FrameLayout(this);
            layer.setBackgroundColor(surfaceGroundColor());
            WebView view = new WebView(this);
            MainActivityWebViews.configure(
                this,
                view,
                MainActivityWebViews.Role.ROOT_OVERLAY,
                surfaceGroundColor()
            );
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
            MainActivityWebViews.applySystemBarInsets(layer, false);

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
            refreshVisibleTheme();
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
            if (!SpaceNavigationPolicy.canAcceptCustomRootHandoff(savedSpaces, normalizedRoot, handoff)) {
                showError();
                return;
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

    void onOverlayPageFinished(WebView view) {
        if (view != null && (view == rootView || view == auth)) probeTheme(view, false);
    }

    void closeRootWindow(WebView window) {
        runOnUiThread(() -> {
            if (window != null && window == rootView) closeRootAndReturn();
        });
    }

    void closeRoot() {
        rootHandoffGeneration++;
        WebView view = rootView;
        FrameLayout layer = rootLayer;
        rootView = null;
        rootLayer = null;
        rootTheme = SurfaceThemePolicy.ResolvedTheme.UNKNOWN;
        if (view != null) view.stopLoading();
        if (layer != null && layer.getParent() instanceof ViewGroup) {
            ((ViewGroup) layer.getParent()).removeView(layer);
        }
        if (view != null) view.destroy();
        refreshVisibleTheme();
    }

    private void closeRootAndReturn() {
        closeRoot();
        SpaceNavigationPolicy.RootCloseTarget target =
            SpaceNavigationPolicy.resolveRootCloseTarget(spaceCommitted && space != null, spaceRequested);
        if (target == SpaceNavigationPolicy.RootCloseTarget.RESTORE_SPACE) {
            if (local != null) local.setVisibility(View.GONE);
            space.setVisibility(View.VISIBLE);
            space.onResume();
            if (updater != null) updater.setSpaceVisible(true);
            refreshVisibleTheme();
        } else {
            showChooser();
        }
    }

    boolean isSpaceAddress(String url) {
        SpaceList list = new SpaceStore(this).spaces();
        String origin = list.activeOrigin();
        boolean isBridge = origin != null && directSession.isBridgePage(url, origin);
        return SpaceNavigationPolicy.isAllowedSpaceAddress(list, url, isBridge);
    }

    /** A canonical loopback redirect blocked by another saved port. */
    boolean isBlockedCanonical(String url) {
        return SpaceNavigationPolicy.isBlockedCanonicalRedirect(new SpaceStore(this).spaces(), url);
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
        if (mediaPermissions != null) mediaPermissions.dismissAll();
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
        spaceDocumentGeneration++;
        spacePageFinished = false;
        spaceTopGate.onDocumentStarted();
        cancelSafeTopProbe();
        if (spaceShell != null) ViewCompat.requestApplyInsets(spaceShell);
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
        spacePageFinished = true;
        if (space != null && spaceRequested && space.getVisibility() == View.VISIBLE) {
            probeTheme(space, false);
        }
        if (!isPendingSpace(url)) return;
        SpaceStore store = new SpaceStore(this);
        String origin = store.spaces().activeOrigin();
        if (origin == null) return;
        if (directSession.isBridgePage(url, origin)) {
            String peerPage = directSession.toPeerUrl(url);
            lastRequested = peerPage;
            lastSpaceUrl = peerPage;
            directSession.notePage(url);
            PushHttpClient.Transport pushTransport = PushHttpClient.bridgeTransport(
                directSession.bridgeForOrigin(origin),
                directSession.cookieHeaderForOrigin(origin)
            );
            UnifiedPushManager.syncSessionIfNeeded(this, origin, pushTransport);
            BuiltInPushManager.syncSessionIfNeeded(this, origin, pushTransport);
            return;
        }
        if (SpaceAddress.sameOrigin(url, origin)) {
            lastRequested = origin;
            lastSpaceUrl = SpaceNavigationPolicy.sanitizeRetainedSpaceUrl(url, origin);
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
            committedSpaceUrl = SpaceNavigationPolicy.sanitizeRetainedSpaceUrl(
                url,
                SpaceAddress.originOf(url)
            );
            if (changedSpace) {
                // The new document is now the current history entry, so this
                // removes the previous Space without clearing the one we show.
                space.clearHistory();
                spaceTheme = SurfaceThemePolicy.ResolvedTheme.UNKNOWN;
            }
            space.setVisibility(View.VISIBLE);
            local.setVisibility(View.GONE);
            if (updater != null) updater.setSpaceVisible(true);
            spacePageFinished = false;
            applySurfaceTheme();
            spaceTopGate.onDocumentStarted();
            cancelSafeTopProbe();
            if (spaceShell != null) ViewCompat.requestApplyInsets(spaceShell);
            probeTheme(space, false);
            scheduleThemeProbe();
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
     * cookie and the provider's callback reads it. Account linking and a bind
     * URL without a ticket keep this window, which shares the app's cookie jar
     * and has no native bridge; a ticketed MCP bind URL is handed to Chrome
     * Custom Tabs by {@link AuthWebViewClient} so the system browser's GitHub
     * session can be used. Opening an unticketed bind URL in the system
     * browser would leave the nonce cookie in another jar, so the Space would
     * refuse the callback.
     */
    boolean openAuthWindow(Message resultMsg) {
        runOnUiThread(() -> {
            closeAuth();
            if (resultMsg == null || !(resultMsg.obj instanceof WebView.WebViewTransport)) return;

            authTheme = SurfaceThemePolicy.ResolvedTheme.UNKNOWN;
            FrameLayout layer = new FrameLayout(this);
            layer.setBackgroundColor(surfaceGroundColor());
            WebView view = new WebView(this);
            MainActivityWebViews.configure(
                this,
                view,
                MainActivityWebViews.Role.AUTH_OVERLAY,
                surfaceGroundColor()
            );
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

            MainActivityWebViews.applySystemBarInsets(layer, true);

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
            refreshVisibleTheme();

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
        authHiddenForMcpBrowser = false;
        authTheme = SurfaceThemePolicy.ResolvedTheme.UNKNOWN;
        if (view != null) view.stopLoading();
        if (layer != null && layer.getParent() instanceof ViewGroup) {
            ((ViewGroup) layer.getParent()).removeView(layer);
        }
        if (view != null) view.destroy();
        refreshVisibleTheme();
    }

    boolean showFileChooser(ValueCallback<Uri[]> callback, WebChromeClient.FileChooserParams params) {
        return fileChooser != null && fileChooser.showFileChooser(callback, params);
    }

    void requestMediaPermission(PermissionRequest request) {
        if (mediaPermissions != null) mediaPermissions.request(request);
    }

    void cancelMediaPermissionRequest(PermissionRequest request) {
        if (mediaPermissions != null) mediaPermissions.cancel(request);
    }

    private void watchBack() {
        getOnBackPressedDispatcher().addCallback(
            this,
            new OnBackPressedCallback(true) {
                @Override
                public void handleOnBackPressed() {
                    boolean localVisible = local != null && local.getVisibility() == View.VISIBLE;
                    boolean spaceVisible = space != null && space.getVisibility() == View.VISIBLE;
                    boolean authShown = authVisible();
                    boolean needsSpaceLookup =
                        !authShown && rootView == null && !localVisible && spaceVisible;
                    String localShown = localVisible ? local.getUrl() : null;
                    String spaceShown = needsSpaceLookup ? space.getUrl() : null;
                    SpaceList spaces = needsSpaceLookup ? new SpaceStore(MainActivity.this).spaces() : null;
                    SpaceNavigationPolicy.BackAction action = SpaceNavigationPolicy.resolveBackAction(
                        authShown,
                        rootView != null,
                        rootView != null && rootView.canGoBack(),
                        localVisible,
                        localShown,
                        localUrl(),
                        spaceVisible,
                        spaceShown,
                        spaces
                    );
                    switch (action) {
                        case CLOSE_AUTH:
                            closeAuth();
                            return;
                        case ROOT_GO_BACK:
                            rootHandoffGeneration++;
                            rootView.goBack();
                            return;
                        case CLOSE_ROOT_AND_RETURN:
                            closeRootAndReturn();
                            return;
                        case SHOW_CHOOSER:
                            showChooser();
                            return;
                        case EVALUATE_CHOOSER_BACK:
                            local.evaluateJavascript(
                                CHOOSER_BACK_JS,
                                value -> {
                                    if (!"true".equals(value)) finish();
                                }
                            );
                            return;
                        case EVALUATE_CONSOLE_BACK: {
                            String consoleUrl = spaceShown;
                            String activeOrigin = spaces == null ? null : spaces.activeOrigin();
                            // The Hosted Console keeps its route in history state
                            // (often null) and its sections as same-document
                            // entries, so step Console history, then WebView
                            // history, then Space root.
                            space.evaluateJavascript(
                                CONSOLE_BACK_JS,
                                value -> {
                                    if (space == null) return;
                                    SpaceNavigationPolicy.ConsoleBackAction next =
                                        SpaceNavigationPolicy.resolveConsoleBackResult(
                                            consoleUrl,
                                            space.getUrl(),
                                            value,
                                            space.canGoBack(),
                                            activeOrigin
                                        );
                                    switch (next) {
                                        case HISTORY_BACK:
                                            space.evaluateJavascript("history.back()", null);
                                            break;
                                        case WEBVIEW_GO_BACK:
                                            space.goBack();
                                            break;
                                        case LOAD_SPACE_ROOT:
                                            space.loadUrl(activeOrigin + "/");
                                            break;
                                        case SHOW_CHOOSER:
                                            showChooser();
                                            break;
                                        case IGNORE:
                                        default:
                                            break;
                                    }
                                }
                            );
                            return;
                        }
                        case EVALUATE_SPACE_ROOT_STATE:
                            // The client keeps its phone routes as history state, not
                            // as URL changes, so ask it whether a Chat, library, or
                            // other surface is open before deciding what Back means.
                            space.evaluateJavascript(
                                ROOT_STATE_JS,
                                value -> {
                                    String activeOrigin = new SpaceStore(MainActivity.this)
                                        .spaces()
                                        .activeOrigin();
                                    SpaceNavigationPolicy.SpaceRootBackAction next =
                                        SpaceNavigationPolicy.resolveSpaceRootBackResult(
                                            value,
                                            activeOrigin
                                        );
                                    if (next == SpaceNavigationPolicy.SpaceRootBackAction.HISTORY_BACK) {
                                        space.evaluateJavascript("history.back()", null);
                                    } else if (next == SpaceNavigationPolicy.SpaceRootBackAction.SHOW_CHOOSER) {
                                        showChooser();
                                    } else {
                                        finish();
                                    }
                                }
                            );
                            return;
                        case FINISH:
                        default:
                            finish();
                    }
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

    void openExternal(Uri url) {
        if (url == null || !ExternalUriPolicy.isAllowed(url.toString())) {
            return;
        }
        Intent intent = new Intent(Intent.ACTION_VIEW, url);
        intent.addCategory(Intent.CATEGORY_BROWSABLE);
        intent.setComponent(null);
        intent.setSelector(null);
        try {
            startActivity(intent);
        } catch (ActivityNotFoundException | SecurityException ignored) {
            // No app accepts the address; staying put is the safe answer.
        }
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, @NonNull String[] permissions, @NonNull int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (downloads != null) downloads.onRequestPermissionsResult(requestCode, grantResults);
    }
}
