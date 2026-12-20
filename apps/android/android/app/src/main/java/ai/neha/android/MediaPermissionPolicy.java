package ai.neha.android;

/**
 * Decides whether a Space page may receive a WebView media permission request.
 *
 * <p>Plain Java so the origin and resource checks are unit-tested without
 * Android. Only the active Space's own origin may ask, and only for camera or
 * microphone capture; every other origin or resource is refused.
 */
final class MediaPermissionPolicy {

    static final String RESOURCE_VIDEO_CAPTURE = "android.webkit.resource.VIDEO_CAPTURE";
    static final String RESOURCE_AUDIO_CAPTURE = "android.webkit.resource.AUDIO_CAPTURE";

    interface OriginCheck {
        boolean isSpaceAddress(String origin);
    }

    private MediaPermissionPolicy() {}

    static boolean allows(String origin, String[] resources, OriginCheck spaceOrigin) {
        if (origin == null || origin.trim().isEmpty()) return false;
        if (spaceOrigin == null || !spaceOrigin.isSpaceAddress(origin)) return false;
        if (resources == null || resources.length == 0) return false;
        for (String resource : resources) {
            if (!isAllowedResource(resource)) return false;
        }
        return true;
    }

    static boolean isAllowedResource(String resource) {
        return RESOURCE_VIDEO_CAPTURE.equals(resource) || RESOURCE_AUDIO_CAPTURE.equals(resource);
    }
}
