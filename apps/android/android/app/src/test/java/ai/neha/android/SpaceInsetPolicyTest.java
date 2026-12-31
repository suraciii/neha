package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class SpaceInsetPolicyTest {

    private static SpaceInsetPolicy.Edges edges(int left, int top, int right, int bottom) {
        return new SpaceInsetPolicy.Edges(left, top, right, bottom);
    }

    private static void assertEdges(
        SpaceInsetPolicy.Edges actual,
        int left,
        int top,
        int right,
        int bottom
    ) {
        assertEquals("left", left, actual.left);
        assertEquals("top", top, actual.top);
        assertEquals("right", right, actual.right);
        assertEquals("bottom", bottom, actual.bottom);
    }

    @Test
    public void versionGateUsesMilestone144() {
        assertFalse(SpaceInsetPolicy.supportsSpaceTopRelease(null));
        assertFalse(SpaceInsetPolicy.supportsSpaceTopRelease(""));
        assertFalse(SpaceInsetPolicy.supportsSpaceTopRelease("not-a-version"));
        assertFalse(SpaceInsetPolicy.supportsSpaceTopRelease("136.0.7103.100"));
        assertFalse(SpaceInsetPolicy.supportsSpaceTopRelease("139.0.7258.150"));
        assertFalse(SpaceInsetPolicy.supportsSpaceTopRelease("140.0.7339.80"));
        assertFalse(SpaceInsetPolicy.supportsSpaceTopRelease("143.0.7499.192"));
        assertTrue(SpaceInsetPolicy.supportsSpaceTopRelease("144.0.7559.132"));
        assertTrue(SpaceInsetPolicy.supportsSpaceTopRelease("145.0.7632.46"));
        assertTrue(SpaceInsetPolicy.supportsSpaceTopRelease("144"));
    }

    @Test
    public void versionParserUsesTheLeadingNumberAndRejectsUnusableValues() {
        assertEquals(144, SpaceInsetPolicy.webViewMajorVersion("144.0.7559.132"));
        assertEquals(144, SpaceInsetPolicy.webViewMajorVersion("Chrome/144.0.7559.132"));
        assertEquals(139, SpaceInsetPolicy.webViewMajorVersion("139.0.0.0"));
        assertEquals(0, SpaceInsetPolicy.webViewMajorVersion(null));
        assertEquals(0, SpaceInsetPolicy.webViewMajorVersion(""));
        assertEquals(0, SpaceInsetPolicy.webViewMajorVersion("   "));
        assertEquals(0, SpaceInsetPolicy.webViewMajorVersion("system webview"));
        assertEquals(0, SpaceInsetPolicy.webViewMajorVersion("999999999999999999999999"));
    }

    @Test
    public void unionTakesMaximumPerSideNeverSum() {
        SpaceInsetPolicy.Plan plan = SpaceInsetPolicy.resolve(
            edges(0, 24, 0, 16),
            edges(12, 44, 0, 0),
            true,
            false,
            0,
            0,
            false
        );
        assertEdges(plan.containerPadding, 12, 0, 0, 0);
        assertEdges(plan.webViewInsets, 0, 44, 0, 16);
        assertEquals(44, SpaceInsetPolicy.Edges.max(edges(0, 24, 0, 16), edges(12, 44, 0, 0)).top);
        assertTrue(plan.webViewInsets.top != 24 + 44);
    }

    @Test
    public void releasedSpaceTopConsumesLeftRightNativelyAndKeepsBottomForWebView() {
        SpaceInsetPolicy.Plan plan = SpaceInsetPolicy.resolve(
            edges(4, 24, 6, 20),
            edges(0, 0, 0, 0),
            true,
            false,
            0,
            0,
            false
        );
        assertEdges(plan.containerPadding, 4, 0, 6, 0);
        assertEdges(plan.webViewInsets, 0, 24, 0, 20);
    }

    @Test
    public void bannerKeepsTopSafeAreaNativelyWithoutDoublePaddingTheWebView() {
        SpaceInsetPolicy.Plan plan = SpaceInsetPolicy.resolve(
            edges(0, 24, 0, 16),
            edges(0, 44, 0, 0),
            true,
            true,
            45,
            0,
            false
        );
        assertEdges(plan.containerPadding, 0, 44, 0, 0);
        assertEdges(plan.webViewInsets, 0, 0, 0, 16);
    }

    @Test
    public void webViewReceivesOnlyTheTopInsetItActuallyIntersects() {
        SpaceInsetPolicy.Plan plan = SpaceInsetPolicy.resolve(
            edges(0, 44, 0, 0),
            edges(0, 0, 0, 0),
            true,
            false,
            0,
            10,
            false
        );
        assertEdges(plan.containerPadding, 0, 0, 0, 0);
        assertEdges(plan.webViewInsets, 0, 34, 0, 0);
    }

    @Test
    public void fallbackKeepsNativeTopPaddingAndZeroWebViewTop() {
        for (boolean bannerVisible : new boolean[] { false, true }) {
            SpaceInsetPolicy.Plan plan = SpaceInsetPolicy.resolve(
                edges(4, 24, 4, 20),
                edges(0, 44, 0, 0),
                false,
                bannerVisible,
                45,
                0,
                false
            );
            assertEdges(plan.containerPadding, 4, 44, 4, 0);
            assertEdges(plan.webViewInsets, 0, 0, 0, 20);
        }
    }

    @Test
    public void overlayConsumesAllFourSidesWhenAsked() {
        SpaceInsetPolicy.Plan plan = SpaceInsetPolicy.resolve(
            edges(4, 24, 4, 20),
            edges(0, 44, 0, 0),
            false,
            false,
            0,
            0,
            true
        );
        assertEdges(plan.containerPadding, 4, 44, 4, 20);
        assertEdges(plan.webViewInsets, 0, 0, 0, 0);
    }

    @Test
    public void cutoutOnTheSideIsConsumedNatively() {
        SpaceInsetPolicy.Plan plan = SpaceInsetPolicy.resolve(
            edges(0, 0, 0, 0),
            edges(44, 0, 0, 0),
            true,
            false,
            0,
            0,
            false
        );
        assertEdges(plan.containerPadding, 44, 0, 0, 0);
        assertEdges(plan.webViewInsets, 0, 0, 0, 0);
    }

    @Test
    public void remainingTopInsetIsTheActualIntersection() {
        assertEquals(44, SpaceInsetPolicy.remainingTopInset(44, 0));
        assertEquals(34, SpaceInsetPolicy.remainingTopInset(44, 10));
        assertEquals(0, SpaceInsetPolicy.remainingTopInset(44, 44));
        assertEquals(0, SpaceInsetPolicy.remainingTopInset(44, 100));
        assertEquals(0, SpaceInsetPolicy.remainingTopInset(0, 10));
        assertEquals(44, SpaceInsetPolicy.remainingTopInset(44, -5));
    }

    @Test
    public void nullAndNegativeInputsAreClamped() {
        assertEdges(SpaceInsetPolicy.Edges.max(null, edges(-5, -1, 10, 0)), 0, 0, 10, 0);
        assertEdges(SpaceInsetPolicy.Edges.max(edges(-5, -1, 10, 0), null), 0, 0, 10, 0);
        assertEdges(SpaceInsetPolicy.Edges.max(null, null), 0, 0, 0, 0);

        SpaceInsetPolicy.Plan plan = SpaceInsetPolicy.resolve(
            edges(0, 24, 0, 0),
            edges(0, 0, 0, 0),
            true,
            true,
            -45,
            -10,
            false
        );
        assertEdges(plan.containerPadding, 0, 24, 0, 0);
        assertEdges(plan.webViewInsets, 0, 0, 0, 0);
    }
}
