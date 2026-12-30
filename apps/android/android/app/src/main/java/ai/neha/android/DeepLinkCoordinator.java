package ai.neha.android;

import android.webkit.CookieManager;
import androidx.appcompat.app.AlertDialog;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;

/**
 * Deep-link confirmation and Space-invitation redemption for {@link MainActivity}.
 *
 * <p>Parses {@code neha://} links and shared HTTPS links, asks the User before
 * saving a new Space, and redeems a Space invitation over HTTP. It never owns
 * the Activity's navigation; the Activity's {@code openSpace},
 * {@code openSpaceDirect}, and {@code openDeploymentRoot} stay the only paths
 * into a WebView.
 */
final class DeepLinkCoordinator {

    private final MainActivity activity;
    private AlertDialog deepLinkDialog;

    DeepLinkCoordinator(MainActivity activity) {
        this.activity = activity;
    }

    /** Routes one {@code ACTION_VIEW} URI; returns whether the shell consumed it. */
    boolean handleViewIntent(String dataString) {
        DeepLink link = DeepLink.parseUri(dataString);
        if (link == null) return false;
        if (link.kind() == DeepLink.Kind.AUTH_DONE) {
            CustomTabsAuth auth = activity.customTabsAuth();
            if (auth != null) auth.pokePoll();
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
            activity.confirmDirectPair(link.code(), link.origin(), null);
            return true;
        }
        return false;
    }

    /** Routes one shared {@code text/plain} payload; returns whether the shell consumed it. */
    boolean handleSharedText(String sharedText) {
        DeepLink link = DeepLink.parseSharedText(sharedText);
        if (link == null) return false;
        if (link.kind() == DeepLink.Kind.DIRECT) {
            activity.confirmDirectPair(link.code(), link.origin(), null);
        } else {
            handleDeepLinkOpen(link);
        }
        return true;
    }

    private void handleDeepLinkOpen(DeepLink link) {
        SpaceStore store = new SpaceStore(activity);
        SpaceList list = store.spaces();
        if (list.savedOrigin(link.origin()) != null) {
            store.switchTo(link.origin());
            activity.openSpace(link.url());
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
                activity.runOnUiThread(() -> {
                    if (activity.isFinishing() || activity.isDestroyed()) return;
                    if (rootOrigin != null) {
                        activity.openDeploymentRoot(rootOrigin, link.url());
                    } else {
                        confirmDeepLinkOpen(link);
                    }
                });
            },
            "neha-deeplink-root"
        ).start();
    }

    private void confirmDeepLinkOpen(DeepLink link) {
        SpaceStore store = new SpaceStore(activity);
        SpaceList list = store.spaces();
        if (list.hasHostnameConflict(link.origin())) {
            activity.showErrorNotice(R.string.error_hostname_conflict);
            return;
        }
        if (list.origins().size() >= SpaceList.MAX_SPACES) {
            activity.showErrorNotice(
                activity.getString(R.string.error_space_limit, SpaceList.MAX_SPACES)
            );
            return;
        }
        dismiss();
        AlertDialog dialog = new AlertDialog.Builder(
            activity,
            androidx.appcompat.R.style.Theme_AppCompat_DayNight_Dialog
        )
            .setTitle(R.string.deeplink_open_title)
            .setMessage(activity.getString(R.string.deeplink_open_message, link.origin()))
            .setPositiveButton(R.string.deeplink_confirm_open, (ignored, which) -> {
                SpaceStore confirmStore = new SpaceStore(activity);
                try {
                    if (!confirmStore.add(link.origin())) {
                        activity.showErrorNotice(
                            activity.getString(
                                R.string.error_space_limit,
                                SpaceList.MAX_SPACES
                            )
                        );
                        return;
                    }
                } catch (IllegalArgumentException conflict) {
                    activity.showErrorNotice(R.string.error_hostname_conflict);
                    return;
                }
                activity.openSpace(link.url());
            })
            .setNegativeButton(R.string.action_cancel, null)
            .create();
        deepLinkDialog = dialog;
        dialog.show();
    }

    private void confirmAndRedeemJoin(DeepLink link) {
        dismiss();
        AlertDialog dialog = new AlertDialog.Builder(
            activity,
            androidx.appcompat.R.style.Theme_AppCompat_DayNight_Dialog
        )
            .setTitle(R.string.deeplink_join_title)
            .setMessage(activity.getString(R.string.deeplink_join_message, link.origin()))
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
                    activity.showErrorNotice(R.string.deeplink_join_failed);
                    return;
                }
                String targetOrigin = SpaceAddress.originOf(finalUrl);
                SpaceBootstrap bootstrap = targetOrigin == null
                    ? null
                    : NehaSpacePlugin.fetchBootstrap(targetOrigin);

                activity.runOnUiThread(() -> {
                    if (activity.isFinishing() || activity.isDestroyed() || targetOrigin == null) {
                        return;
                    }
                    // Validate and persist the Space BEFORE writing Host cookies
                    // so a refused space limit or hostname conflict never leaves
                    // cookies behind in Android's CookieManager.
                    SpaceStore store = new SpaceStore(activity);
                    try {
                        if (!store.saveSpaceWithBootstrap(targetOrigin, bootstrap)) {
                            activity.showErrorNotice(
                                activity.getString(
                                    R.string.error_space_limit,
                                    SpaceList.MAX_SPACES
                                )
                            );
                            return;
                        }
                    } catch (IllegalArgumentException conflict) {
                        activity.showErrorNotice(R.string.error_hostname_conflict);
                        return;
                    }

                    CookieManager cookies = CookieManager.getInstance();
                    for (String header : finalCookies) {
                        cookies.setCookie(link.origin(), header);
                    }
                    cookies.flush();
                    NehaSpacePlugin.syncCatalogInBackground(activity);

                    activity.openSpaceDirect(finalUrl, false);
                });
            },
            "neha-deeplink-redeem"
        ).start();
    }

    /** Dismisses the confirmation dialog, if one is showing. */
    void dismiss() {
        AlertDialog dialog = deepLinkDialog;
        deepLinkDialog = null;
        if (dialog != null) dialog.dismiss();
    }
}
