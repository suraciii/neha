package ai.neha.android;

import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class SpaceStoreReadTest {
    @Test
    public void anAbsentListIsAnEmptyList() {
        SpaceList list = SpaceStoreRead.decode(null, false, 1024);
        assertNotNull(list);
        assertTrue(list.origins().isEmpty());
    }

    @Test
    public void aDamagedOversizedOrNonStringListIsUnreadableNotNullEmpty() {
        SpaceList valid = new SpaceList();
        valid.add("https://home.example.com");
        assertNull(SpaceStoreRead.decode("{\"origins\":", true, 4096));
        assertNull(SpaceStoreRead.decode(42, true, 4096));
        assertNull(SpaceStoreRead.decode(null, true, 4096));
        String json = valid.toJson();
        assertNull(SpaceStoreRead.decode(json, true, json.length() - 1));
    }

    @Test
    public void aValidSavedListRoundTrips() {
        SpaceList list = new SpaceList();
        list.add("https://home.example.com");
        SpaceList restored = SpaceStoreRead.decode(list.toJson(), true, 4096);
        assertNotNull(restored);
        assertTrue(restored.origins().contains("https://home.example.com"));
    }
}
