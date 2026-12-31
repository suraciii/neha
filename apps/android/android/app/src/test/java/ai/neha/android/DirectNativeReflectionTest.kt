package ai.neha.android

import ai.neha.android.p2p.FfiException
import ai.neha.android.p2p.classifyError
import java.lang.reflect.Modifier
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Verifies the reflective bridge contract in [NativeDirectBridgeFacade] against the real compiled
 * Kotlin facade `ai.neha.android.p2p.DirectNative` and `ai.neha.android.p2p.P2pContext` without
 * loading `libneha_p2p_ffi.so`.
 *
 * Kept as a Kotlin Gradle JVM test outside `scripts/check_android.py`'s SDK-free Java 8 list so
 * Gradle's `testDebugUnitTest` catches any method rename, parameter drift, or return-type mismatch
 * immediately.
 */
class DirectNativeReflectionTest {

    @Test
    fun nativeDirectBridgeFacadeBindsRealDirectNative() {
        val directNative = Class.forName("ai.neha.android.p2p.DirectNative")
        val facade = NativeDirectBridgeFacade.forTesting(directNative)
        assertTrue(facade.available())

        assertStaticMethod(
            directNative,
            "pair",
            String::class.java,
            String::class.java,
            String::class.java,
            String::class.java,
            String::class.java,
        )
        assertStaticMethod(
            directNative,
            "start",
            String::class.java,
            String::class.java,
            String::class.java,
        )
        assertStaticMethod(directNative, "stop", Void.TYPE)
        assertStaticMethod(
            directNative,
            "applyGrant",
            String::class.java,
            String::class.java,
            String::class.java,
        )
        assertStaticMethod(directNative, "status", String::class.java)
        assertStaticMethod(directNative, "forget", String::class.java, String::class.java)
        assertStaticMethod(
            directNative,
            "classifyError",
            String::class.java,
            Throwable::class.java,
        )
    }

    @Test
    fun p2pContextExposesStaticInitializeForAndroidContextWithoutLoadingNativeLibrary() {
        val loader = DirectNativeReflectionTest::class.java.classLoader
        val contextType = Class.forName("android.content.Context", false, loader)
        val p2pContext = Class.forName("ai.neha.android.p2p.P2pContext", false, loader)
        assertStaticMethod(p2pContext, "initialize", Void.TYPE, contextType)
    }

    @Test
    fun realDirectNativeClassifiesEveryFfiExceptionVariant() {
        val cases = listOf(
            FfiException.PairingRefused("denied") to Pair("refused", DirectBridgeFacade.Refusal.REFUSED),
            FfiException.InvalidConnectCode("bad") to Pair("refused", DirectBridgeFacade.Refusal.REFUSED),
            FfiException.InvalidArgument("bad") to Pair("refused", DirectBridgeFacade.Refusal.REFUSED),
            FfiException.Connect("timeout") to Pair("unreachable", DirectBridgeFacade.Refusal.UNREACHABLE),
            FfiException.Bridge("failed") to Pair("unreachable", DirectBridgeFacade.Refusal.UNREACHABLE),
            FfiException.Identity("io") to Pair("unreachable", DirectBridgeFacade.Refusal.UNREACHABLE),
            FfiException.InvalidTarget("bad") to Pair("invalid", DirectBridgeFacade.Refusal.INVALID),
            FfiException.Protocol("bad") to Pair("invalid", DirectBridgeFacade.Refusal.INVALID),
            RuntimeException("other") to Pair("invalid", DirectBridgeFacade.Refusal.INVALID),
        )
        for ((error, expected) in cases) {
            val category = classifyError(error)
            assertEquals(expected.first, category)
            assertEquals(expected.second, NativeDirectBridgeFacade.refusalForCategory(category))
        }
    }

    private fun assertStaticMethod(
        owner: Class<*>,
        name: String,
        expectedReturnType: Class<*>,
        vararg parameterTypes: Class<*>,
    ) {
        val method = owner.getMethod(name, *parameterTypes)
        assertTrue("${owner.name}.$name must be public", Modifier.isPublic(method.modifiers))
        assertTrue("${owner.name}.$name must be static", Modifier.isStatic(method.modifiers))
        assertEquals(
            "${owner.name}.$name return type",
            expectedReturnType,
            method.returnType,
        )
    }
}
