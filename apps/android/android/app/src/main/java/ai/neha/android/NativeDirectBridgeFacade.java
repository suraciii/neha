package ai.neha.android;

import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;

/**
 * Reflects the stable JVM facade exposed by the bundled Kotlin direct-access
 * library. Keeping the seam reflective lets the SDK-free Java check compile and
 * test the shell before the native library is built, while a real APK still
 * calls {@code ai.neha.android.p2p.DirectNative} automatically.
 */
final class NativeDirectBridgeFacade implements DirectBridgeFacade {

    private static final String ANDROID_CONTEXT_CLASS = "android.content.Context";
    private static final String P2P_CONTEXT_CLASS = "ai.neha.android.p2p.P2pContext";
    private static final String NATIVE_CLASS = "ai.neha.android.p2p.DirectNative";

    private final Method pair;
    private final Method start;
    private final Method stop;
    private final Method apply;
    private final Method status;
    private final Method forget;
    private final Method classifyError;

    private NativeDirectBridgeFacade(Class<?> nativeClass) throws NoSuchMethodException {
        this.pair = staticMethod(nativeClass, "pair", String.class, String.class, String.class, String.class);
        this.start = staticMethod(nativeClass, "start", String.class, String.class);
        this.stop = staticMethod(nativeClass, "stop");
        this.apply = staticMethod(nativeClass, "applyGrant", String.class, String.class);
        this.status = staticMethod(nativeClass, "status");
        this.forget = staticMethod(nativeClass, "forget", String.class);
        this.classifyError = staticMethod(nativeClass, "classifyError", Throwable.class);
    }

    /**
     * The production facade. Android's native resolver needs the Java VM and a
     * Context before the first FFI call, so the initializer runs before the
     * DirectNative class is loaded. Both names stay reflective to preserve the
     * SDK-free Java check.
     */
    static DirectBridgeFacade load(Object androidContext) {
        if (androidContext == null) return DirectBridgeFacade.unavailable();
        try {
            Class<?> contextType = Class.forName(ANDROID_CONTEXT_CLASS);
            Class<?> initializer = Class.forName(P2P_CONTEXT_CLASS);
            initializer.getMethod("initialize", contextType).invoke(null, androidContext);
            return new NativeDirectBridgeFacade(Class.forName(NATIVE_CLASS));
        } catch (ReflectiveOperationException | LinkageError | SecurityException | IllegalArgumentException absent) {
            return DirectBridgeFacade.unavailable();
        }
    }

    /** Uses an explicit class so JVM tests can exercise the reflection contract without Kotlin. */
    static DirectBridgeFacade forTesting(Class<?> nativeClass) {
        try {
            return new NativeDirectBridgeFacade(nativeClass);
        } catch (ReflectiveOperationException | LinkageError invalid) {
            throw new IllegalArgumentException("The native facade does not match the shell contract.", invalid);
        }
    }

    @Override
    public boolean available() {
        return true;
    }

    @Override
    public DirectPairing pair(String code, String deviceName, String identityPath) throws DirectException {
        try {
            Object answer = pair.invoke(null, code, deviceName, identityPath, null);
            if (!(answer instanceof String)) throw new IllegalArgumentException("The pairing answer is not JSON text.");
            return DirectPairing.parse((String) answer);
        } catch (InvocationTargetException failed) {
            throw failure(failed.getCause() == null ? failed : failed.getCause());
        } catch (ReflectiveOperationException | LinkageError failed) {
            throw failure(failed);
        } catch (IllegalArgumentException invalid) {
            throw new DirectException(Refusal.INVALID, "The pairing answer is invalid.", invalid);
        }
    }

    @Override
    public BridgeInfo start(String targetJson, String identityPath) throws DirectException {
        try {
            Object answer = start.invoke(null, targetJson, identityPath);
            if (!(answer instanceof String)) throw new IllegalArgumentException("The bridge answer is not JSON text.");
            return BridgeInfo.parse((String) answer);
        } catch (InvocationTargetException failed) {
            throw failure(failed.getCause() == null ? failed : failed.getCause());
        } catch (ReflectiveOperationException | LinkageError failed) {
            throw failure(failed);
        } catch (IllegalArgumentException invalid) {
            throw new DirectException(Refusal.INVALID, "The bridge answer is invalid.", invalid);
        }
    }

    @Override
    public void stop() {
        try {
            stop.invoke(null);
        } catch (ReflectiveOperationException | LinkageError ignored) {
            // The shell has already expired the gate and forgotten the descriptor.
        }
    }

    @Override
    public void applyGrant(String targetJson, String relayToken) {
        try {
            apply.invoke(null, targetJson, relayToken);
        } catch (ReflectiveOperationException | LinkageError ignored) {
            // The grant is saved; the next bridge start dials with it anyway.
        }
    }

    @Override
    public String status() {
        try {
            Object answer = status.invoke(null);
            return answer instanceof String ? (String) answer : "{\"state\":\"unavailable\"}";
        } catch (ReflectiveOperationException | LinkageError failed) {
            return "{\"state\":\"unavailable\"}";
        }
    }

    @Override
    public void forgetPeer(String identityPath) {
        try {
            forget.invoke(null, identityPath);
        } catch (ReflectiveOperationException | LinkageError ignored) {
            // Local records are already gone; a later pairing can replace the identity.
        }
    }

    private static Method staticMethod(Class<?> type, String name, Class<?>... parameters)
        throws NoSuchMethodException {
        if (type == null) throw new NoSuchMethodException(name);
        Method method = type.getMethod(name, parameters);
        if (!Modifier.isStatic(method.getModifiers())) throw new NoSuchMethodException(name);
        return method;
    }

    /** Maps safe native error variants to the shell's four user-facing outcomes. */
    private DirectException failure(Throwable error) {
        if (error instanceof LinkageError) {
            return new DirectException(Refusal.UNAVAILABLE, "The native direct-access library is unavailable.", error);
        }
        String category = null;
        try {
            Object answer = classifyError.invoke(null, error);
            if (answer instanceof String) category = (String) answer;
        } catch (ReflectiveOperationException | LinkageError ignored) {
            // Fall through to Refusal.INVALID when classification itself fails.
        }
        return new DirectException(
            refusalForCategory(category),
            "The native direct-access call failed.",
            error
        );
    }

    static Refusal refusalForCategory(String category) {
        if ("refused".equals(category)) return Refusal.REFUSED;
        if ("unreachable".equals(category)) return Refusal.UNREACHABLE;
        if ("unavailable".equals(category)) return Refusal.UNAVAILABLE;
        return Refusal.INVALID;
    }
}
