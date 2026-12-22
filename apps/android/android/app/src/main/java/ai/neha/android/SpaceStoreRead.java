package ai.neha.android;

/**
 * Decodes the saved Space list while preserving the difference between an
 * absent preference and a damaged one. Callers that prune other records must
 * never treat unreadable data as an empty list.
 */
final class SpaceStoreRead {
    private SpaceStoreRead() {}

    /**
     * Returns the decoded list; an empty list when the preference is absent;
     * or null when it is damaged, oversized, or not a string.
     */
    static SpaceList decode(Object value, boolean present, int maxLength) {
        if (!present) return new SpaceList();
        if (!(value instanceof String)) return null;
        String saved = (String) value;
        if (saved.length() > maxLength) return null;
        try {
            return SpaceList.fromJson(saved);
        } catch (IllegalArgumentException damaged) {
            return null;
        }
    }
}
