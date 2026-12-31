package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class SurfaceThemePolicyTest {

    private static final String DARK_PROBE =
        "\"{\\\"theme\\\":\\\"dark\\\",\\\"safeTop\\\":\\\"32px\\\"}\"";
    private static final String UNKNOWN_PROBE =
        "\"{\\\"theme\\\":\\\"\\\",\\\"safeTop\\\":\\\"0px\\\"}\"";

    @Test
    public void parsesTheResolvedDocumentTheme() {
        assertEquals(
            SurfaceThemePolicy.ResolvedTheme.LIGHT,
            SurfaceThemePolicy.parseDocumentTheme("light")
        );
        assertEquals(
            SurfaceThemePolicy.ResolvedTheme.DARK,
            SurfaceThemePolicy.parseDocumentTheme(" dark ")
        );
        assertEquals(
            SurfaceThemePolicy.ResolvedTheme.UNKNOWN,
            SurfaceThemePolicy.parseDocumentTheme(null)
        );
        assertEquals(
            SurfaceThemePolicy.ResolvedTheme.UNKNOWN,
            SurfaceThemePolicy.parseDocumentTheme("")
        );
        assertEquals(
            SurfaceThemePolicy.ResolvedTheme.UNKNOWN,
            SurfaceThemePolicy.parseDocumentTheme("system")
        );
    }

    @Test
    public void iconAppearanceFollowsThePageThemeAndFallsBackToTheSystem() {
        assertTrue(
            SurfaceThemePolicy.lightSystemBarIcons(SurfaceThemePolicy.ResolvedTheme.LIGHT, true)
        );
        assertTrue(
            SurfaceThemePolicy.lightSystemBarIcons(SurfaceThemePolicy.ResolvedTheme.LIGHT, false)
        );
        assertFalse(
            SurfaceThemePolicy.lightSystemBarIcons(SurfaceThemePolicy.ResolvedTheme.DARK, true)
        );
        assertFalse(
            SurfaceThemePolicy.lightSystemBarIcons(SurfaceThemePolicy.ResolvedTheme.DARK, false)
        );
        assertFalse(
            SurfaceThemePolicy.lightSystemBarIcons(SurfaceThemePolicy.ResolvedTheme.UNKNOWN, true)
        );
        assertTrue(
            SurfaceThemePolicy.lightSystemBarIcons(SurfaceThemePolicy.ResolvedTheme.UNKNOWN, false)
        );
    }

    @Test
    public void safeTopReadingIsValidOnlyWhenTheTopInsetIsConfirmed() {
        assertTrue(SurfaceThemePolicy.isSafeTopReadingValid(0, "0px"));
        assertTrue(SurfaceThemePolicy.isSafeTopReadingValid(0, ""));
        assertTrue(SurfaceThemePolicy.isSafeTopReadingValid(0, null));
        assertTrue(SurfaceThemePolicy.isSafeTopReadingValid(24, "24px"));
        assertTrue(SurfaceThemePolicy.isSafeTopReadingValid(24, " 24.0PX "));
        assertTrue(SurfaceThemePolicy.isSafeTopReadingValid(24, "32px"));
        assertFalse(SurfaceThemePolicy.isSafeTopReadingValid(24, "0px"));
        assertFalse(SurfaceThemePolicy.isSafeTopReadingValid(24, "0"));
        assertFalse(SurfaceThemePolicy.isSafeTopReadingValid(24, ""));
        assertFalse(SurfaceThemePolicy.isSafeTopReadingValid(24, null));
        assertFalse(
            SurfaceThemePolicy.isSafeTopReadingValid(24, "env(safe-area-inset-top, 0px)")
        );
        assertFalse(SurfaceThemePolicy.isSafeTopReadingValid(24, "-1px"));
        assertFalse(SurfaceThemePolicy.isSafeTopReadingValid(24, "NaNpx"));
        assertFalse(SurfaceThemePolicy.isSafeTopReadingValid(24, "24"));
    }

    @Test
    public void parsesTheWebViewProbeResultAndRejectsMalformedValues() {
        SurfaceThemePolicy.PageProbe dark = SurfaceThemePolicy.parseProbeResult(DARK_PROBE);
        assertNotNull(dark);
        assertEquals(SurfaceThemePolicy.ResolvedTheme.DARK, dark.theme);
        assertEquals("32px", dark.safeTopCss);

        SurfaceThemePolicy.PageProbe unknown = SurfaceThemePolicy.parseProbeResult(UNKNOWN_PROBE);
        assertNotNull(unknown);
        assertEquals(SurfaceThemePolicy.ResolvedTheme.UNKNOWN, unknown.theme);
        assertEquals("0px", unknown.safeTopCss);

        assertNull(SurfaceThemePolicy.parseProbeResult(null));
        assertNull(SurfaceThemePolicy.parseProbeResult("\"\""));
        assertNull(SurfaceThemePolicy.parseProbeResult("null"));
        assertNull(SurfaceThemePolicy.parseProbeResult("\"{}\""));
        assertNull(SurfaceThemePolicy.parseProbeResult("\"not-json\""));
        assertNull(SurfaceThemePolicy.parseProbeResult("{\"theme\":\"dark\"}"));
    }

    @Test
    public void topReleaseRequiresAKnownThemeAndAValidSafeTopReading() {
        SurfaceThemePolicy.PageProbe dark = SurfaceThemePolicy.parseProbeResult(DARK_PROBE);
        SurfaceThemePolicy.PageProbe unknown = SurfaceThemePolicy.parseProbeResult(UNKNOWN_PROBE);
        assertTrue(SurfaceThemePolicy.allowsTopRelease(24, dark));
        assertTrue(SurfaceThemePolicy.allowsTopRelease(0, dark));
        assertFalse(SurfaceThemePolicy.allowsTopRelease(24, unknown));
        assertFalse(SurfaceThemePolicy.allowsTopRelease(0, unknown));
        assertFalse(SurfaceThemePolicy.allowsTopRelease(24, null));
        assertFalse(
            SurfaceThemePolicy.allowsTopRelease(
                24,
                new SurfaceThemePolicy.PageProbe(SurfaceThemePolicy.ResolvedTheme.DARK, "0px")
            )
        );
        assertTrue(
            SurfaceThemePolicy.allowsTopRelease(
                0,
                new SurfaceThemePolicy.PageProbe(SurfaceThemePolicy.ResolvedTheme.DARK, "0px")
            )
        );
        assertFalse(
            SurfaceThemePolicy.allowsTopRelease(
                0,
                new SurfaceThemePolicy.PageProbe(SurfaceThemePolicy.ResolvedTheme.DARK, "")
            )
        );
        assertFalse(
            SurfaceThemePolicy.allowsTopRelease(
                24,
                new SurfaceThemePolicy.PageProbe(SurfaceThemePolicy.ResolvedTheme.LIGHT, "")
            )
        );
    }
}
