package ai.neha.android;

/**
 * The one seam between the shell and the native direct-access library.
 *
 * <p>The shell never talks to the FFI directly. It asks this facade, so the
 * plain-Java lifecycle, cookie, and download logic are tested against a fake
 * and the real library is plugged in at {@link DirectSession#facade()} alone.
 * Every method is blocking and must run off the main thread: the production
 * adapter reflects the stable {@code ai.neha.android.p2p.DirectNative} JVM
 * facade without making the SDK-free Java check depend on Kotlin compilation.
 */
interface DirectBridgeFacade {

    /** What a refused call means to the user; the library's own text is never shown. */
    enum Refusal {
        /** This build carries no direct-access library. */
        UNAVAILABLE,
        /** The Space refused the code, or the code expired. */
        REFUSED,
        /** The Space's computer cannot be reached right now. */
        UNREACHABLE,
        /** The library answered with something the shell cannot trust. */
        INVALID
    }

    /** A refused facade call. The message may hold detail for a developer, never a token. */
    final class DirectException extends Exception {
        private final Refusal refusal;

        DirectException(Refusal refusal, String message) {
            super(message);
            this.refusal = refusal;
        }

        DirectException(Refusal refusal, String message, Throwable cause) {
            super(message, cause);
            this.refusal = refusal;
        }

        Refusal refusal() {
            return refusal;
        }
    }

    /** Whether this build can pair and bridge at all. */
    boolean available();

    /**
     * Pairs this device with a connect code. Returns the session and the
     * Space's direct target; the code is single-use and short-lived.
     */
    DirectPairing pair(String code, String deviceName, String identityPath) throws DirectException;

    /** Starts the loopback bridge for one saved target; returns its descriptor. */
    BridgeInfo start(String targetJson, String identityPath) throws DirectException;

    /** Stops the running bridge and releases its socket; safe when none runs. */
    void stop();

    /**
     * Hands a renewed relay grant to the bridge running for {@code targetJson},
     * which keeps serving without a restart. A no-op when no bridge runs for
     * that Space; the saved record is the shell's to update first.
     */
    void applyGrant(String targetJson, String relayToken);

    /** The library's own status document, for diagnostics only. */
    String status();

    /** Forgets this device's pairing identity at {@code identityPath}. */
    void forgetPeer(String identityPath);

    /** The facade a build without the native library uses: every call is refused. */
    static DirectBridgeFacade unavailable() {
        return Unavailable.INSTANCE;
    }

    /** The facade of a build that carries no direct-access library. */
    final class Unavailable implements DirectBridgeFacade {
        static final Unavailable INSTANCE = new Unavailable();

        private Unavailable() {}

        @Override
        public boolean available() {
            return false;
        }

        @Override
        public DirectPairing pair(String code, String deviceName, String identityPath) throws DirectException {
            throw new DirectException(Refusal.UNAVAILABLE, "This build has no direct-access library.");
        }

        @Override
        public BridgeInfo start(String targetJson, String identityPath) throws DirectException {
            throw new DirectException(Refusal.UNAVAILABLE, "This build has no direct-access library.");
        }

        @Override
        public void stop() {}

        @Override
        public void applyGrant(String targetJson, String relayToken) {}

        @Override
        public String status() {
            return "{\"state\":\"unavailable\"}";
        }

        @Override
        public void forgetPeer(String identityPath) {}
    }
}
