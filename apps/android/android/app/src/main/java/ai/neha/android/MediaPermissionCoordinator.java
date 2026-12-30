package ai.neha.android;

import android.Manifest;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.webkit.PermissionRequest;
import androidx.activity.result.ActivityResultLauncher;
import androidx.appcompat.app.AlertDialog;
import androidx.core.content.ContextCompat;
import java.util.ArrayList;
import java.util.List;

/**
 * WebView camera and microphone permission flow for {@link MainActivity}.
 *
 * <p>Only the active Space's origin may ask; the User sees one shell-owned
 * dialog before Android's system prompt, and a pending request is denied when
 * a newer one arrives or the Activity goes away.
 */
final class MediaPermissionCoordinator {

    private final MainActivity activity;
    private ActivityResultLauncher<String[]> mediaPermissionLauncher;

    private PermissionRequest pendingMediaPermission;
    private String[] pendingMediaResources;
    private PermissionRequest awaitingMediaPermission;
    private String[] awaitingMediaResources;
    private AlertDialog mediaPermissionDialog;

    MediaPermissionCoordinator(MainActivity activity) {
        this.activity = activity;
    }

    /** Installs the launcher registered by {@code MainActivity.onCreate}. */
    void attachLauncher(ActivityResultLauncher<String[]> mediaPermissionLauncher) {
        this.mediaPermissionLauncher = mediaPermissionLauncher;
    }

    /** Handles one WebView media-permission request on the UI thread. */
    void request(PermissionRequest request) {
        if (request == null) return;
        activity.runOnUiThread(() -> handleMediaPermissionRequest(request));
    }

    /** Cancels a request the WebView withdrew before the User answered. */
    void cancel(PermissionRequest request) {
        activity.runOnUiThread(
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

    /** Continues after Android's system permission prompt. */
    void onSystemPermissionsResult() {
        PermissionRequest request = awaitingMediaPermission;
        String[] resources = awaitingMediaResources;
        awaitingMediaPermission = null;
        awaitingMediaResources = null;
        if (request == null || resources == null) return;
        grantAllowedMediaResources(request, resources);
    }

    /** Denies every pending request and closes the dialog on Activity teardown. */
    void dismissAll() {
        denyAwaitingMediaPermission();
        denyPendingMediaPermission();
    }

    private void handleMediaPermissionRequest(PermissionRequest request) {
        if (activity.isFinishing() || activity.isDestroyed()) {
            denyPermission(request);
            return;
        }
        Uri originUri = request.getOrigin();
        String origin = originUri == null ? null : originUri.toString();
        String[] resources = request.getResources();
        if (!MediaPermissionPolicy.allows(origin, resources, activity::isSpaceAddress)) {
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

    private void showMediaPermissionDialog(String origin, String[] resources) {
        String host = SpaceAddress.labelOf(origin);
        DirectSession session = activity.directSession();
        String directName = session == null ? null : session.displayName(origin);
        if (directName != null && !directName.isEmpty()) host = directName;
        if (host == null || host.isEmpty()) host = origin;
        AlertDialog.Builder builder = new AlertDialog.Builder(
            activity,
            androidx.appcompat.R.style.Theme_AppCompat_DayNight_Dialog
        );
        builder.setTitle(R.string.media_permission_title);
        builder.setMessage(
            activity.getString(
                R.string.media_permission_message,
                host,
                mediaAccessLabel(resources)
            )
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
        if (camera && microphone) {
            return activity.getString(R.string.media_permission_camera_microphone);
        }
        if (microphone) return activity.getString(R.string.media_permission_microphone);
        return activity.getString(R.string.media_permission_camera);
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
                ContextCompat.checkSelfPermission(activity, permission) !=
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

    private void grantAllowedMediaResources(PermissionRequest request, String[] resources) {
        List<String> granted = new ArrayList<>();
        for (String resource : resources) {
            String permission = mediaPermissionFor(resource);
            if (
                permission != null &&
                ContextCompat.checkSelfPermission(activity, permission) ==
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
        activity.reconcileVoiceCallService();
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
}
