@file:JvmName("DirectNative")

package ai.neha.android.p2p

/**
 * Stable JVM facade for the Java Android shell.
 *
 * Every call is synchronous and may block for up to 30 seconds while pairing;
 * call these static methods from a background thread, never the main thread.
 */
fun pair(
    code: String,
    deviceName: String,
    identityPath: String,
    relayToken: String?,
): String = pairConnectCode(code, deviceName, identityPath, relayToken)

fun start(targetJson: String, identityPath: String): String =
    startBridge(targetJson, identityPath)

fun stop() {
    stopBridge()
}

fun status(): String = bridgeStatus()

fun forget(identityPath: String): String = forgetPeer(identityPath)
