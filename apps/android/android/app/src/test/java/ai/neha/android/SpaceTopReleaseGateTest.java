package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class SpaceTopReleaseGateTest {

    private static SurfaceThemePolicy.PageProbe probe(String theme, String safeTop) {
        return new SurfaceThemePolicy.PageProbe(
            SurfaceThemePolicy.parseDocumentTheme(theme),
            safeTop
        );
    }

    private static SpaceTopReleaseGate supportedGate() {
        SpaceTopReleaseGate gate = new SpaceTopReleaseGate();
        gate.setSupported(true);
        return gate;
    }

    @Test
    public void firstFrameWithoutSafeTopWaitsThenReleasesAndConfirms() {
        SpaceTopReleaseGate gate = supportedGate();

        // Production first frame: boot.css has no :root --safe-top yet.
        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(gate.generation(), probe("light", ""), false)
        );
        assertFalse(gate.isReleaseActive());
        assertFalse(gate.isFallbackLocked());

        // tokens.css activates: --safe-top resolves to 0px before release.
        assertEquals(
            SpaceTopReleaseGate.Action.ENABLE_RELEASE,
            gate.onProbe(gate.generation(), probe("light", "0px"), true)
        );
        assertTrue(gate.isReleaseActive());
        assertFalse(gate.isFallbackLocked());

        // The released WebView reports the real inset through env().
        assertTrue(gate.noteTopInset(32));
        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(gate.generation(), probe("light", "32px"), true)
        );
        assertTrue(gate.isReleaseActive());
        assertFalse(gate.isFallbackLocked());
    }

    @Test
    public void missingThemeOrDeclarationBeforeReleaseNeverLocksFallback() {
        SpaceTopReleaseGate gate = supportedGate();
        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(gate.generation(), probe("", ""), false)
        );
        assertFalse(gate.isReleaseActive());
        assertFalse(gate.isFallbackLocked());

        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(gate.generation(), probe("", "0px"), true)
        );
        assertFalse(gate.isFallbackLocked());

        assertEquals(
            SpaceTopReleaseGate.Action.ENABLE_RELEASE,
            gate.onProbe(gate.generation(), probe("dark", "0px"), true)
        );
        assertTrue(gate.isReleaseActive());
    }

    @Test
    public void twoFailedReadingsAfterReleaseLockTheNativeFallback() {
        SpaceTopReleaseGate gate = supportedGate();
        gate.onProbe(gate.generation(), probe("dark", "0px"), false);
        gate.noteTopInset(32);

        assertEquals(
            SpaceTopReleaseGate.Action.SCHEDULE_RECHECK,
            gate.onProbe(gate.generation(), probe("dark", "0px"), false)
        );
        assertTrue(gate.isReleaseActive());
        assertFalse(gate.isFallbackLocked());

        assertEquals(
            SpaceTopReleaseGate.Action.FALLBACK,
            gate.onProbe(gate.generation(), probe("dark", "0px"), true)
        );
        assertFalse(gate.isReleaseActive());
        assertTrue(gate.isFallbackLocked());
    }

    @Test
    public void stalePreReleaseOrPreInsetProbeIsIgnored() {
        SpaceTopReleaseGate gate = supportedGate();
        int beforeEnable = gate.generation();
        gate.onProbe(beforeEnable, probe("light", "0px"), false);
        int beforeInset = gate.generation();
        gate.noteTopInset(32);

        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(beforeEnable, probe("light", "0px"), true)
        );
        assertTrue(gate.isReleaseActive());
        assertFalse(gate.isFallbackLocked());

        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(beforeInset, probe("light", "0px"), true)
        );
        assertTrue(gate.isReleaseActive());
        assertFalse(gate.isFallbackLocked());
    }

    @Test
    public void changingTopInsetResetsFailureCountAndInvalidatesOldProbes() {
        SpaceTopReleaseGate gate = supportedGate();
        gate.onProbe(gate.generation(), probe("light", "0px"), false);
        gate.noteTopInset(32);
        assertEquals(
            SpaceTopReleaseGate.Action.SCHEDULE_RECHECK,
            gate.onProbe(gate.generation(), probe("light", "0px"), false)
        );
        int failedGeneration = gate.generation();

        assertTrue(gate.noteTopInset(24));
        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(failedGeneration, probe("light", "0px"), true)
        );
        assertFalse(gate.isFallbackLocked());

        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(gate.generation(), probe("light", "24px"), true)
        );
        assertTrue(gate.isReleaseActive());
    }

    @Test
    public void missingThemeAfterReleaseLocksFallback() {
        SpaceTopReleaseGate gate = supportedGate();
        gate.onProbe(gate.generation(), probe("light", "0px"), false);
        gate.noteTopInset(32);
        assertEquals(
            SpaceTopReleaseGate.Action.FALLBACK,
            gate.onProbe(gate.generation(), probe("", "32px"), true)
        );
        assertFalse(gate.isReleaseActive());
        assertTrue(gate.isFallbackLocked());
    }

    @Test
    public void zeroTopInsetWhileBannerIsVisibleAcceptsZeroReading() {
        SpaceTopReleaseGate gate = supportedGate();
        gate.onProbe(gate.generation(), probe("dark", "0px"), false);
        assertFalse(gate.noteTopInset(0));
        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(gate.generation(), probe("dark", "0px"), true)
        );
        assertTrue(gate.noteTopInset(32));
        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(gate.generation(), probe("dark", "32px"), true)
        );
        assertTrue(gate.isReleaseActive());
    }

    @Test
    public void nullProbeLocksOnlyAfterReleaseAndPositiveInset() {
        SpaceTopReleaseGate gate = supportedGate();
        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(gate.generation(), null, true)
        );
        gate.onProbe(gate.generation(), probe("light", "0px"), false);
        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(gate.generation(), null, true)
        );
        gate.noteTopInset(32);
        assertEquals(
            SpaceTopReleaseGate.Action.FALLBACK,
            gate.onProbe(gate.generation(), null, true)
        );
        assertTrue(gate.isFallbackLocked());
    }

    @Test
    public void unsupportedWebViewNeverReleases() {
        SpaceTopReleaseGate gate = new SpaceTopReleaseGate();
        gate.setSupported(false);
        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(gate.generation(), probe("light", "0px"), true)
        );
        assertFalse(gate.isReleaseActive());
        assertFalse(gate.isFallbackLocked());
    }

    @Test
    public void newDocumentReturnsToNativeTopAndInvalidatesOldProbes() {
        SpaceTopReleaseGate gate = supportedGate();
        gate.onProbe(gate.generation(), probe("dark", "0px"), false);
        gate.noteTopInset(32);
        gate.onProbe(gate.generation(), probe("dark", "32px"), true);
        assertTrue(gate.isReleaseActive());
        int oldGeneration = gate.generation();

        gate.onDocumentStarted();
        assertFalse(gate.isReleaseActive());
        assertFalse(gate.isFallbackLocked());
        assertEquals(
            SpaceTopReleaseGate.Action.NONE,
            gate.onProbe(oldGeneration, probe("dark", "32px"), true)
        );
        assertFalse(gate.isReleaseActive());
        assertEquals(
            SpaceTopReleaseGate.Action.ENABLE_RELEASE,
            gate.onProbe(gate.generation(), probe("dark", "0px"), false)
        );
        assertTrue(gate.isReleaseActive());
    }
}
