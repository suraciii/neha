package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class MediaPermissionPolicyTest {

    private static final String SPACE = "https://space.example.com";
    private static final String[] VIDEO = new String[] { MediaPermissionPolicy.RESOURCE_VIDEO_CAPTURE };
    private static final String[] AUDIO = new String[] { MediaPermissionPolicy.RESOURCE_AUDIO_CAPTURE };
    private static final String[] BOTH = new String[] {
        MediaPermissionPolicy.RESOURCE_VIDEO_CAPTURE,
        MediaPermissionPolicy.RESOURCE_AUDIO_CAPTURE
    };

    @Test
    public void allowsCameraAndMicrophoneFromTheActiveSpace() {
        MediaPermissionPolicy.OriginCheck space = origin -> SPACE.equals(SpaceAddress.originOf(origin));
        assertTrue(MediaPermissionPolicy.allows(SPACE + "/", VIDEO, space));
        assertTrue(MediaPermissionPolicy.allows(SPACE + "/chat", AUDIO, space));
        assertTrue(MediaPermissionPolicy.allows(SPACE + "/", BOTH, space));
    }

    @Test
    public void rejectsUnknownResourcesAndMixedRequests() {
        MediaPermissionPolicy.OriginCheck space = origin -> true;
        assertFalse(MediaPermissionPolicy.allows(SPACE, new String[] { "android.webkit.resource.MIDI_SYSEX" }, space));
        assertFalse(MediaPermissionPolicy.allows(SPACE, new String[] {
            MediaPermissionPolicy.RESOURCE_VIDEO_CAPTURE,
            "android.webkit.resource.PROTECTED_MEDIA_ID"
        }, space));
        assertFalse(MediaPermissionPolicy.allows(SPACE, new String[0], space));
        assertFalse(MediaPermissionPolicy.allows(SPACE, null, space));
        assertFalse(MediaPermissionPolicy.allows(SPACE, new String[] { null }, space));
    }

    @Test
    public void rejectsMissingOrForeignOriginsWithoutConsultingTheActivity() {
        boolean[] consulted = new boolean[] { false };
        MediaPermissionPolicy.OriginCheck check = origin -> {
            consulted[0] = true;
            return true;
        };
        assertFalse(MediaPermissionPolicy.allows(null, VIDEO, check));
        assertFalse(MediaPermissionPolicy.allows("   ", VIDEO, check));
        assertFalse(consulted[0]);
        assertFalse(MediaPermissionPolicy.allows("https://evil.example.com", VIDEO, origin -> false));
        assertFalse(MediaPermissionPolicy.allows(SPACE, VIDEO, null));
    }

    @Test
    public void resourceNamesMatchTheWebViewContract() {
        assertEquals("android.webkit.resource.VIDEO_CAPTURE", MediaPermissionPolicy.RESOURCE_VIDEO_CAPTURE);
        assertEquals("android.webkit.resource.AUDIO_CAPTURE", MediaPermissionPolicy.RESOURCE_AUDIO_CAPTURE);
        assertTrue(MediaPermissionPolicy.isAllowedResource(MediaPermissionPolicy.RESOURCE_VIDEO_CAPTURE));
        assertTrue(MediaPermissionPolicy.isAllowedResource(MediaPermissionPolicy.RESOURCE_AUDIO_CAPTURE));
        assertFalse(MediaPermissionPolicy.isAllowedResource(MediaPermissionPolicy.RESOURCE_AUDIO_CAPTURE + " "));
        assertFalse(MediaPermissionPolicy.isAllowedResource(null));
    }
}
