package ai.neha.android;

import android.Manifest;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.webkit.MimeTypeMap;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import androidx.activity.result.ActivityResultLauncher;
import androidx.core.content.ContextCompat;
import androidx.core.content.FileProvider;
import java.io.File;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/**
 * File-picker and camera-capture flow for {@link MainActivity}.
 *
 * <p>The Activity registers all four {@code ActivityResultLauncher}s in
 * {@code onCreate} and hands them here; this coordinator only holds the one
 * pending WebView callback and the temporary capture file.
 */
final class FileChooserCoordinator {

    private final MainActivity activity;
    private ActivityResultLauncher<String[]> fileChooserLauncher;
    private ActivityResultLauncher<String[]> singleFileChooserLauncher;
    private ActivityResultLauncher<Uri> takePictureLauncher;
    private ActivityResultLauncher<String> cameraPermissionLauncher;

    private ValueCallback<Uri[]> pendingFileChooser;
    private boolean fileChooserMultiple;
    private boolean pendingFileChooserCapture;
    private File pendingCaptureFile;
    private Uri pendingCaptureUri;

    FileChooserCoordinator(MainActivity activity) {
        this.activity = activity;
    }

    /** Installs the launchers registered by {@code MainActivity.onCreate}. */
    void attachLaunchers(
        ActivityResultLauncher<String[]> fileChooserLauncher,
        ActivityResultLauncher<String[]> singleFileChooserLauncher,
        ActivityResultLauncher<Uri> takePictureLauncher,
        ActivityResultLauncher<String> cameraPermissionLauncher
    ) {
        this.fileChooserLauncher = fileChooserLauncher;
        this.singleFileChooserLauncher = singleFileChooserLauncher;
        this.takePictureLauncher = takePictureLauncher;
        this.cameraPermissionLauncher = cameraPermissionLauncher;
    }

    /** Serves one WebView file-chooser request; always consumes the callback. */
    boolean showFileChooser(ValueCallback<Uri[]> callback, WebChromeClient.FileChooserParams params) {
        if (callback == null) return false;
        cancelPending();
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
                ContextCompat.checkSelfPermission(activity, Manifest.permission.CAMERA) !=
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
            cancelPending();
        }
        return true;
    }

    /** Delivers the document picker's answer to the pending WebView callback. */
    void deliverFileChooserResult(List<Uri> uris) {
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

    /** Delivers the camera capture's answer to the pending WebView callback. */
    void onTakePictureResult(boolean success) {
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

    /** Continues the capture flow once Android answers the camera permission prompt. */
    void onCameraPermissionResult(boolean granted) {
        if (!pendingFileChooserCapture || pendingFileChooser == null) return;
        if (granted) {
            launchCapture();
        } else {
            failPendingFileChooser(R.string.file_chooser_camera_permission_denied);
        }
    }

    /** Releases the pending callback and deletes any temporary capture file. */
    void cancelPending() {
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
        activity.showErrorNotice(messageRes);
    }

    private void deleteCaptureFile(File file) {
        if (file != null && file.exists()) {
            //noinspection ResultOfMethodCallIgnored
            file.delete();
        }
    }

    private File createCaptureFile() {
        File directory = new File(activity.getCacheDir(), "captures");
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
            return FileProvider.getUriForFile(
                activity,
                activity.getPackageName() + ".fileprovider",
                file
            );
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
}
