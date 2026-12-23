package ai.neha.android;

import android.Manifest;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.Gravity;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import androidx.activity.OnBackPressedCallback;
import androidx.annotation.NonNull;
import androidx.appcompat.app.AppCompatActivity;
import androidx.camera.core.CameraInfoUnavailableException;
import androidx.camera.core.CameraSelector;
import androidx.camera.core.ImageAnalysis;
import androidx.camera.core.ImageProxy;
import androidx.camera.core.Preview;
import androidx.camera.lifecycle.ProcessCameraProvider;
import androidx.camera.view.PreviewView;
import androidx.core.content.ContextCompat;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowInsetsCompat;
import com.google.common.util.concurrent.ListenableFuture;
import com.google.zxing.BarcodeFormat;
import com.google.zxing.BinaryBitmap;
import com.google.zxing.DecodeHintType;
import com.google.zxing.MultiFormatReader;
import com.google.zxing.PlanarYUVLuminanceSource;
import com.google.zxing.ReaderException;
import com.google.zxing.Result;
import com.google.zxing.common.HybridBinarizer;
import java.nio.ByteBuffer;
import java.util.EnumMap;
import java.util.EnumSet;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicLong;

/**
 * The full-screen QR scanner behind the chooser's Scan QR code button.
 *
 * <p>The camera is used only after {@link NehaSpacePlugin#scanQr} has the
 * permission and launches this activity for result. The preview fills the
 * screen; QR codes are decoded from the camera's YUV frames with ZXing on a
 * single analyzer thread, and the exact scanned text goes back in the result
 * Intent. The chooser then hands that text to the existing address rules and
 * connect flow, so this activity never saves a Space itself.
 *
 * <p>The Space WebView cannot reach this activity or the plugin, and a scan
 * result is untrusted input: it is decoded here and validated natively by
 * {@link SpaceAddress#parse}.
 */
public class ScanActivity extends AppCompatActivity {

    public static final String EXTRA_SCANNED_TEXT = "ai.neha.android.scannedText";
    public static final String EXTRA_SCAN_ERROR = "ai.neha.android.scanError";

    // A phone screen holds still long enough for a few frames a second; asking
    // ZXing for every camera frame would only heat the device.
    private static final long DECODE_INTERVAL_MS = 250;

    private final AtomicBoolean finished = new AtomicBoolean(false);
    private final AtomicLong lastDecodeAt = new AtomicLong(0);

    private PreviewView previewView;
    private ExecutorService analyzer;
    private MultiFormatReader reader;
    private ProcessCameraProvider cameraProvider;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (
            ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            // The plugin requests the camera before launching this activity; a
            // missing grant means the User should simply return to manual entry.
            setResult(RESULT_CANCELED);
            finish();
            return;
        }
        reader = new MultiFormatReader();
        Map<DecodeHintType, Object> hints = new EnumMap<>(DecodeHintType.class);
        hints.put(DecodeHintType.POSSIBLE_FORMATS, EnumSet.of(BarcodeFormat.QR_CODE));
        hints.put(DecodeHintType.TRY_HARDER, Boolean.TRUE);
        reader.setHints(hints);
        analyzer = Executors.newSingleThreadExecutor(
            task -> {
                Thread thread = new Thread(task, "neha-qr-scan");
                thread.setDaemon(true);
                return thread;
            }
        );

        setContentView(buildContent());
        getOnBackPressedDispatcher().addCallback(
            this,
            new OnBackPressedCallback(true) {
                @Override
                public void handleOnBackPressed() {
                    cancel();
                }
            }
        );
        startCamera();
    }

    @Override
    protected void onDestroy() {
        if (cameraProvider != null) cameraProvider.unbindAll();
        if (analyzer != null) analyzer.shutdownNow();
        super.onDestroy();
    }

    private FrameLayout buildContent() {
        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);

        previewView = new PreviewView(this);
        previewView.setScaleType(PreviewView.ScaleType.FILL_CENTER);
        root.addView(
            previewView,
            new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        );

        LinearLayout header = new LinearLayout(this);
        header.setOrientation(LinearLayout.VERTICAL);
        header.setGravity(Gravity.CENTER_HORIZONTAL);
        header.setBackgroundColor(0x99000000);
        header.setPadding(dp(24), dp(16), dp(24), dp(16));

        TextView title = new TextView(this);
        title.setText(getString(R.string.scan_title));
        title.setTextColor(Color.WHITE);
        title.setTextSize(18);
        title.setGravity(Gravity.CENTER);
        header.addView(title);

        TextView hint = new TextView(this);
        hint.setText(getString(R.string.scan_hint));
        hint.setTextColor(0xCCFFFFFF);
        hint.setTextSize(14);
        hint.setGravity(Gravity.CENTER);
        hint.setPadding(0, dp(6), 0, 0);
        header.addView(hint);

        FrameLayout.LayoutParams headerParams = new FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        );
        headerParams.gravity = Gravity.TOP;
        root.addView(header, headerParams);

        Button cancel = new Button(this);
        cancel.setText(getString(R.string.action_cancel));
        cancel.setAllCaps(false);
        cancel.setTextColor(Color.WHITE);
        cancel.setTextSize(16);
        cancel.setBackgroundColor(0x99000000);
        cancel.setMinWidth(dp(160));
        cancel.setOnClickListener(view -> cancel());
        FrameLayout.LayoutParams cancelParams = new FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT,
            dp(52)
        );
        cancelParams.gravity = Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL;
        cancelParams.setMargins(dp(24), 0, dp(24), dp(32));
        root.addView(cancel, cancelParams);

        // Android 15 draws the activity edge to edge. Keep the header below the
        // status bar and the Cancel button above the navigation bar; the preview
        // fills the room between them.
        ViewCompat.setOnApplyWindowInsetsListener(
            root,
            (view, insets) -> {
                Insets bars = insets.getInsets(
                    WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout()
                );
                view.setPadding(bars.left, bars.top, bars.right, bars.bottom);
                return insets;
            }
        );
        return root;
    }

    private void startCamera() {
        ListenableFuture<ProcessCameraProvider> future = ProcessCameraProvider.getInstance(this);
        future.addListener(
            () -> {
                if (isFinishing() || isDestroyed()) return;
                ProcessCameraProvider provider;
                try {
                    provider = future.get();
                } catch (Exception error) {
                    failToOpen();
                    return;
                }
                cameraProvider = provider;
                try {
                    bindCamera(provider);
                } catch (RuntimeException error) {
                    failToOpen();
                }
            },
            ContextCompat.getMainExecutor(this)
        );
    }

    private void bindCamera(ProcessCameraProvider provider) {
        Preview preview = new Preview.Builder().build();
        preview.setSurfaceProvider(previewView.getSurfaceProvider());

        ImageAnalysis analysis = new ImageAnalysis.Builder()
            .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
            .setOutputImageFormat(ImageAnalysis.OUTPUT_IMAGE_FORMAT_YUV_420_888)
            .build();
        analysis.setAnalyzer(analyzer, this::analyze);

        CameraSelector selector = CameraSelector.DEFAULT_BACK_CAMERA;
        try {
            if (!provider.hasCamera(selector)) selector = CameraSelector.DEFAULT_FRONT_CAMERA;
        } catch (CameraInfoUnavailableException | RuntimeException ignored) {
            // Let bindToLifecycle report the failure if the device has no camera.
        }
        provider.unbindAll();
        provider.bindToLifecycle(this, selector, preview, analysis);
    }

    private void analyze(@NonNull ImageProxy image) {
        try {
            if (finished.get()) return;
            long now = SystemClock.elapsedRealtime();
            if (now - lastDecodeAt.get() < DECODE_INTERVAL_MS) return;
            lastDecodeAt.set(now);
            String text = decode(image);
            if (text != null) deliver(text);
        } finally {
            image.close();
        }
    }

    /** Decodes the camera's luminance plane; ZXing finds a QR at any rotation. */
    private String decode(ImageProxy image) {
        if (image.getPlanes().length == 0) return null;
        ImageProxy.PlaneProxy plane = image.getPlanes()[0];
        ByteBuffer buffer = plane.getBuffer();
        int width = image.getWidth();
        int height = image.getHeight();
        int rowStride = plane.getRowStride();
        if (width <= 0 || height <= 0 || rowStride < width) return null;

        int capacity = rowStride * height;
        int length = Math.min(buffer.remaining(), capacity);
        // The final row may be shorter than the stride; refuse a frame that does
        // not carry every pixel the luminance source will read.
        if (length < (height - 1) * rowStride + width) return null;
        byte[] luminance = new byte[capacity];
        buffer.get(luminance, 0, length);

        PlanarYUVLuminanceSource source = new PlanarYUVLuminanceSource(
            luminance,
            rowStride,
            height,
            0,
            0,
            width,
            height,
            false
        );
        try {
            Result result = reader.decodeWithState(new BinaryBitmap(new HybridBinarizer(source)));
            return result == null ? null : result.getText();
        } catch (ReaderException ignored) {
            return null;
        }
    }

    private void deliver(String text) {
        if (!finished.compareAndSet(false, true)) return;
        runOnUiThread(
            () -> {
                if (isFinishing() || isDestroyed()) return;
                Intent result = new Intent();
                result.putExtra(EXTRA_SCANNED_TEXT, text);
                setResult(RESULT_OK, result);
                finish();
            }
        );
    }

    private void cancel() {
        if (!finished.compareAndSet(false, true)) return;
        setResult(RESULT_CANCELED);
        finish();
    }

    private void failToOpen() {
        if (finished.getAndSet(true)) return;
        Intent result = new Intent();
        result.putExtra(EXTRA_SCAN_ERROR, R.string.camera_unavailable);
        setResult(RESULT_CANCELED, result);
        finish();
    }

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }
}
