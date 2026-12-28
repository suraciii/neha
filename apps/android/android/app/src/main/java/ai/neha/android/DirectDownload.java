package ai.neha.android;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.media.MediaScannerConnection;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.provider.MediaStore;
import android.webkit.MimeTypeMap;
import androidx.annotation.RequiresApi;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.concurrent.Executors;
import java.util.concurrent.ThreadFactory;

/**
 * Saves a file a direct Space offers into the system Downloads folder.
 *
 * <p>The system DownloadManager cannot carry the bridge gate, so the shell
 * streams the file itself through {@link BridgeHttp}, which dials the bridge's
 * loopback port and sends the gate and the session only there. The copy
 * streams straight into the Downloads entry, so a large file never sits whole
 * in memory, and a failed or refused transfer leaves no partial file behind.
 * Ordinary HTTPS Spaces keep the system DownloadManager.
 */
final class DirectDownload {

    /** What the user is told; every call is delivered on the main thread. */
    interface Listener {
        void onStarted(String fileName);

        void onSaved(String fileName);

        void onFailed();
    }

    private static final int TIMEOUT_MS = 60_000;

    private final Context context;
    private final java.util.concurrent.ExecutorService io;
    private final android.os.Handler main = new android.os.Handler(android.os.Looper.getMainLooper());

    DirectDownload(Context context) {
        this.context = context.getApplicationContext() == null ? context : context.getApplicationContext();
        this.io = Executors.newSingleThreadExecutor(
            new ThreadFactory() {
                @Override
                public Thread newThread(Runnable runnable) {
                    Thread thread = new Thread(runnable, "neha-direct-download");
                    thread.setDaemon(true);
                    return thread;
                }
            }
        );
    }

    private void tell(Runnable call) {
        main.post(call);
    }

    /**
     * Stops accepting transfers and interrupts one in flight; the activity is
     * going away, so the worker thread must not outlive it.
     */
    void shutdown() {
        io.shutdownNow();
    }

    /**
     * Starts the transfer. {@code url} must be a page of {@code bridge}; the
     * cookie header comes from the session and is sent to nothing else.
     */
    void start(
        BridgeInfo bridge,
        String cookieHeader,
        String url,
        String userAgent,
        String contentDisposition,
        String mimeType,
        Listener listener
    ) {
        if (url == null || bridge == null || cookieHeader == null) {
            tell(listener::onFailed);
            return;
        }
        if (io.isShutdown()) return;
        Uri parsed = Uri.parse(url);
        StringBuilder target = new StringBuilder(parsed.getEncodedPath() == null ? "/" : parsed.getEncodedPath());
        if (parsed.getEncodedQuery() != null) target.append('?').append(parsed.getEncodedQuery());
        String path = BridgeHttp.validTarget(target.toString());
        if (path == null || bridge == null || cookieHeader == null
            || !SpaceAddress.sameOrigin(bridge.url(), url)
            || BridgeGate.requestCookieHeader(bridge, null, url) == null) {
            tell(listener::onFailed);
            return;
        }
        String fromWebView = contentDisposition;
        String fromWebViewMime = mimeType;
        io.execute(
            () -> transfer(bridge, cookieHeader, path, userAgent, fromWebView, fromWebViewMime, listener)
        );
    }

    private void transfer(
        BridgeInfo bridge,
        String cookieHeader,
        String path,
        String userAgent,
        String contentDisposition,
        String mimeType,
        Listener listener
    ) {
        try (BridgeHttp.Response response = BridgeHttp.get(
            bridge,
            cookieHeader,
            path,
            userAgent,
            BridgeHttp.loopbackOpener(),
            TIMEOUT_MS
        )) {
            if (!response.ok()) {
                tell(listener::onFailed);
                return;
            }
            String type = mimeType;
            if (type == null || type.isEmpty()) type = cleanType(response.header("content-type"));
            String disposition = contentDisposition != null
                ? contentDisposition
                : response.header("content-disposition");
            String name = fileName(disposition, path, type);
            tell(() -> listener.onStarted(name));
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                saveToMediaStore(response.body(), name, type);
            } else {
                saveToDownloadsDirectory(response.body(), name, type);
            }
            String saved = name;
            tell(() -> listener.onSaved(saved));
        } catch (IOException | RuntimeException failed) {
            tell(listener::onFailed);
        }
    }

    @RequiresApi(Build.VERSION_CODES.Q)
    private void saveToMediaStore(InputStream body, String name, String type) throws IOException {
        ContentResolver resolver = context.getContentResolver();
        ContentValues values = new ContentValues();
        values.put(MediaStore.Downloads.DISPLAY_NAME, name);
        if (type != null && !type.isEmpty()) values.put(MediaStore.Downloads.MIME_TYPE, type);
        values.put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS);
        values.put(MediaStore.Downloads.IS_PENDING, 1);
        Uri item = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
        if (item == null) throw new IOException("Downloads refused the entry");
        boolean complete = false;
        try {
            try (OutputStream out = resolver.openOutputStream(item)) {
                if (out == null) throw new IOException("Downloads refused the stream");
                copy(body, out);
                out.flush();
            }
            ContentValues published = new ContentValues();
            published.put(MediaStore.Downloads.IS_PENDING, 0);
            if (resolver.update(item, published, null, null) <= 0) {
                throw new IOException("Downloads refused to publish");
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
    private void saveToDownloadsDirectory(InputStream body, String name, String type) throws IOException {
        File directory = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS);
        if (!directory.exists() && !directory.mkdirs()) {
            throw new IOException("Could not open the Downloads folder");
        }
        File target = uniqueFile(directory, name);
        boolean complete = false;
        try (OutputStream out = new FileOutputStream(target)) {
            copy(body, out);
            out.flush();
            complete = true;
        } finally {
            if (!complete && target.exists() && !target.delete()) {
                target.deleteOnExit();
            }
        }
        if (type != null && !type.isEmpty()) {
            MediaScannerConnection.scanFile(context, new String[] { target.getAbsolutePath() }, new String[] { type }, null);
        }
    }

    private static void copy(InputStream in, OutputStream out) throws IOException {
        byte[] buffer = new byte[64 * 1024];
        int read;
        while ((read = in.read(buffer)) >= 0) {
            out.write(buffer, 0, read);
        }
    }

    static File uniqueFile(File directory, String name) {
        File candidate = new File(directory, name);
        int suffix = 1;
        int dot = name.lastIndexOf('.');
        String stem = dot > 0 ? name.substring(0, dot) : name;
        String extension = dot > 0 ? name.substring(dot) : "";
        while (candidate.exists() && suffix < 10_000) {
            candidate = new File(directory, stem + " (" + suffix + ")" + extension);
            suffix++;
        }
        return candidate;
    }

    /** The file name from the response, the address, or the type, sanitized for the filesystem. */
    static String fileName(String contentDisposition, String path, String type) {
        return DownloadName.forDirectDownload(contentDisposition, path, extensionOf(type));
    }

    private static String cleanType(String type) {
        if (type == null) return null;
        int semicolon = type.indexOf(';');
        return (semicolon >= 0 ? type.substring(0, semicolon) : type).trim();
    }

    private static String extensionOf(String type) {
        if (type == null || type.isEmpty()) return null;
        return MimeTypeMap.getSingleton().getExtensionFromMimeType(cleanType(type));
    }
}
