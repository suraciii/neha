package ai.neha.android;

import android.Manifest;
import android.app.DownloadManager;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.content.pm.PackageManager;
import android.media.MediaScannerConnection;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.provider.MediaStore;
import android.webkit.CookieManager;
import android.webkit.URLUtil;
import android.widget.Toast;
import androidx.annotation.RequiresApi;
import androidx.core.content.ContextCompat;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.util.Locale;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * Downloads, exports, and image saving for {@link MainActivity}.
 *
 * <p>Hosted downloads stay in Android's {@code DownloadManager}; a direct
 * Space's file streams through its loopback bridge because the system service
 * must never carry the bridge gate. Exports and data: links decode off the
 * main thread and land in Downloads or the Pictures album through MediaStore.
 */
final class SpaceDownloadCoordinator {

    private static final int DOWNLOAD_PERMISSION = 7001;
    private static final String IMAGE_ALBUM = "Neha";

    private final MainActivity activity;

    private String pendingDownloadUrl;
    private String pendingDownloadUserAgent;
    private String pendingDownloadContentDisposition;
    private String pendingDownloadMimeType;
    private String pendingExportMessage;
    private boolean storagePermissionPending;

    SpaceDownloadCoordinator(MainActivity activity) {
        this.activity = activity;
    }

    /**
     * Downloads stay in Android's DownloadManager, not in the WebView, so the
     * file lands in Downloads and the notification belongs to the system. The
     * request carries the Space's cookie because the URL is same-origin with
     * the page and the endpoint expects the signed-in session. A file from a
     * direct Space cannot go that way: the system DownloadManager would have
     * to carry the bridge gate, so the shell streams it itself.
     */
    void download(
        String url,
        String userAgent,
        String contentDisposition,
        String mimeType,
        long contentLength
    ) {
        if (url == null) return;
        String scheme = schemeOf(url);
        if (!scheme.equals("data") && !scheme.equals("http") && !scheme.equals("https")) {
            activity.showErrorNotice(R.string.download_unsupported);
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

    /**
     * Saves one export-channel message, asking for the legacy storage
     * permission first when Android still needs it.
     */
    void saveExportMessage(String json) {
        if (!hasStoragePermission()) {
            pendingExportMessage = json;
            requestStoragePermissionIfNeeded();
            return;
        }
        decodeExportMessage(json);
    }

    /** Finishes a download or export that was waiting on the storage prompt. */
    void onRequestPermissionsResult(int requestCode, int[] grantResults) {
        if (requestCode != DOWNLOAD_PERMISSION) return;
        storagePermissionPending = false;
        boolean granted =
            grantResults.length > 0 && grantResults[0] == PackageManager.PERMISSION_GRANTED;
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
                activity.showErrorNotice(R.string.download_storage_permission);
            }
            return;
        }
        if (exportMessage != null) decodeExportMessage(exportMessage);
        if (url != null) proceedDownload(url, userAgent, contentDisposition, mimeType);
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
            || ContextCompat.checkSelfPermission(
                activity,
                Manifest.permission.WRITE_EXTERNAL_STORAGE
            ) == PackageManager.PERMISSION_GRANTED;
    }

    private void requestStoragePermissionIfNeeded() {
        if (storagePermissionPending) return;
        storagePermissionPending = true;
        activity.requestPermissions(
            new String[] { Manifest.permission.WRITE_EXTERNAL_STORAGE },
            DOWNLOAD_PERMISSION
        );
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
        DirectSession session = activity.directSession();
        DirectDownload download = activity.directDownload();
        if (session == null || download == null) {
            activity.showErrorNotice(R.string.download_unsupported);
            return;
        }
        BridgeInfo bridge = session.bridgeFor(url);
        String cookie = session.cookieHeaderFor(url);
        if (bridge == null || cookie == null) {
            activity.showErrorNotice(R.string.download_unsupported);
            return;
        }
        download.start(
            bridge,
            cookie,
            url,
            userAgent,
            contentDisposition,
            mimeType,
            new DirectDownload.Listener() {
                @Override
                public void onStarted(String fileName) {
                    if (!activity.isFinishing() && !activity.isDestroyed()) {
                        Toast.makeText(
                            activity,
                            activity.getString(R.string.download_started, fileName),
                            Toast.LENGTH_SHORT
                        ).show();
                    }
                }

                @Override
                public void onSaved(String fileName) {
                    if (!activity.isFinishing() && !activity.isDestroyed()) {
                        Toast.makeText(
                            activity,
                            activity.getString(R.string.download_saved, fileName),
                            Toast.LENGTH_SHORT
                        ).show();
                    }
                }

                @Override
                public void onFailed() {
                    activity.showErrorNotice(R.string.download_failed);
                }
            }
        );
    }

    private void enqueueDownload(
        String url,
        String userAgent,
        String contentDisposition,
        String mimeType
    ) {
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
            request.setNotificationVisibility(
                DownloadManager.Request.VISIBILITY_VISIBLE_NOTIFY_COMPLETED
            );
            request.setDestinationInExternalPublicDir(Environment.DIRECTORY_DOWNLOADS, name);
            DownloadManager manager = (DownloadManager) activity.getSystemService(
                Context.DOWNLOAD_SERVICE
            );
            manager.enqueue(request);
            Toast.makeText(
                activity,
                activity.getString(R.string.download_started, name),
                Toast.LENGTH_SHORT
            ).show();
        } catch (RuntimeException refused) {
            activity.showErrorNotice(R.string.download_unsupported);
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
                    activity.showErrorNotice(R.string.download_unsupported);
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
            activity.showErrorNotice(R.string.download_unsupported);
            return;
        }
        String named = ExportDownload.dataUrlName(url);
        if (named == null) named = DownloadName.fromContentDisposition(contentDisposition);
        String fileName = image.fileNameFor(named, System.currentTimeMillis());
        try {
            saveImageToGallery(image, fileName);
        } catch (IOException | RuntimeException failed) {
            activity.showErrorNotice(R.string.image_save_failed);
            return;
        }
        activity.runOnUiThread(
            () -> {
                if (activity.isFinishing() || activity.isDestroyed()) return;
                Toast.makeText(
                    activity,
                    activity.getString(R.string.image_saved, fileName),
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
    private void decodeExportMessage(String json) {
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
                    activity.showErrorNotice(R.string.download_unsupported);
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
            activity.showErrorNotice(R.string.download_failed);
            return;
        }
        activity.runOnUiThread(
            () -> {
                if (activity.isFinishing() || activity.isDestroyed()) return;
                Toast.makeText(
                    activity,
                    activity.getString(R.string.download_saved, export.fileName),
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
        File directory = Environment.getExternalStoragePublicDirectory(
            Environment.DIRECTORY_DOWNLOADS
        );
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
            activity.getApplicationContext(),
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
        ContentResolver resolver = activity.getContentResolver();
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
            activity.getApplicationContext(),
            new String[] { target.getAbsolutePath() },
            new String[] { image.mimeType },
            null
        );
    }
}
