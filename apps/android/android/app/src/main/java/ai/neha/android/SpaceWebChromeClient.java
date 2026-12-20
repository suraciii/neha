package ai.neha.android;

import android.net.Uri;
import android.os.Message;
import android.webkit.PermissionRequest;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebView;

/** The file picker, media permissions, and provider sign-in window for the Space's WebView. */
final class SpaceWebChromeClient extends WebChromeClient {

    private final MainActivity activity;

    SpaceWebChromeClient(MainActivity activity) {
        this.activity = activity;
    }

    @Override
    public boolean onCreateWindow(WebView view, boolean isDialog, boolean isUserGesture, Message resultMsg) {
        return activity.openAuthWindow(resultMsg);
    }

    @Override
    public boolean onShowFileChooser(
        WebView view,
        ValueCallback<Uri[]> callback,
        FileChooserParams params
    ) {
        return activity.showFileChooser(callback, params);
    }

    @Override
    public void onPermissionRequest(PermissionRequest request) {
        activity.requestMediaPermission(request);
    }

    @Override
    public void onPermissionRequestCanceled(PermissionRequest request) {
        activity.cancelMediaPermissionRequest(request);
    }

    @Override
    public void onCloseWindow(WebView window) {
        activity.closeAuthWindow(window);
    }
}
