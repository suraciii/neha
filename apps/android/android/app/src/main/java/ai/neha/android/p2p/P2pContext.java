package ai.neha.android.p2p;

public final class P2pContext {
    static {
        System.loadLibrary("neha_p2p_ffi");
    }

    private P2pContext() {}

    public static void initialize(android.content.Context context) {
        if (context == null) return;
        android.content.Context applicationContext = context.getApplicationContext();
        if (applicationContext != null) initializeNative(applicationContext);
    }

    private static native void initializeNative(android.content.Context context);
}
