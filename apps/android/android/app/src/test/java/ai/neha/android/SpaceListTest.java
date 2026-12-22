package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.util.Arrays;
import java.util.Collections;
import org.junit.Test;

public class SpaceListTest {

    @Test
    public void addNormalizesDeduplicatesAndActivatesWithoutReordering() {
        SpaceList list = new SpaceList();
        assertTrue(list.add("HTTPS://SPACE.Example.COM:443/invite#secret"));
        assertTrue(list.add("https://second.example.com/chat"));
        assertTrue(list.add("https://space.example.com/another-page"));

        assertEquals(
            Arrays.asList("https://space.example.com", "https://second.example.com"),
            list.origins()
        );
        assertEquals("https://space.example.com", list.activeOrigin());
    }

    @Test
    public void addRejectsAnotherOriginOnASavedHostname() {
        SpaceList list = new SpaceList();
        list.add("http://localhost:7612");
        list.add("https://other.example.com");

        IllegalArgumentException portConflict = assertThrows(
            IllegalArgumentException.class,
            () -> list.add("http://localhost:7613/invite#secret")
        );
        assertEquals(SpaceList.HOSTNAME_CONFLICT, portConflict.getMessage());
        IllegalArgumentException schemeConflict = assertThrows(
            IllegalArgumentException.class,
            () -> list.add("https://localhost:7612")
        );
        assertEquals(SpaceList.HOSTNAME_CONFLICT, schemeConflict.getMessage());
        assertEquals(
            Arrays.asList("http://localhost:7612", "https://other.example.com"),
            list.origins()
        );
        assertEquals("https://other.example.com", list.activeOrigin());
    }

    @Test
    public void switchSelectsOnlyAnExactSavedOrigin() {
        SpaceList list = new SpaceList();
        list.add("https://first.example.com");
        list.add("https://second.example.com");

        assertFalse(list.switchTo("https://unsaved.example.com"));
        assertFalse(list.switchTo("https://first.example.com:8443"));
        assertEquals("https://second.example.com", list.activeOrigin());
        assertTrue(list.switchTo("HTTPS://FIRST.EXAMPLE.COM:443/chat"));
        assertEquals("https://first.example.com", list.activeOrigin());
    }

    @Test
    public void forgetRequiresTheExactSavedOrigin() {
        SpaceList list = new SpaceList();
        list.add("http://localhost:7612");
        list.add("https://other.example.com");
        list.switchTo("http://localhost:7612");

        assertFalse(list.forget("http://localhost:7613"));
        assertEquals(
            Arrays.asList("http://localhost:7612", "https://other.example.com"),
            list.origins()
        );
        assertEquals("http://localhost:7612", list.activeOrigin());
        assertTrue(list.forget("http://localhost:7612"));
        assertNull(list.activeOrigin());
    }

    @Test
    public void forgettingTheActiveOriginClearsItAndTheLastOriginMayBeRemoved() {
        SpaceList list = new SpaceList();
        list.add("https://first.example.com");
        list.add("https://second.example.com");

        assertTrue(list.forget("https://second.example.com"));
        assertNull(list.activeOrigin());
        assertEquals(Collections.singletonList("https://first.example.com"), list.origins());
        assertTrue(list.forget("https://first.example.com"));
        assertTrue(list.origins().isEmpty());
        assertNull(list.activeOrigin());
        assertFalse(list.forget("https://first.example.com"));
    }

    @Test
    public void forgettingAnotherOriginKeepsTheActiveSpace() {
        SpaceList list = new SpaceList();
        list.add("https://first.example.com");
        list.add("https://second.example.com");
        list.switchTo("https://first.example.com");

        assertTrue(list.forget("https://second.example.com"));
        assertEquals("https://first.example.com", list.activeOrigin());
        assertEquals(Collections.singletonList("https://first.example.com"), list.origins());
    }

    @Test
    public void listStopsAtTwentyButCanReactivateTheExactSavedOrigin() {
        SpaceList list = new SpaceList();
        for (int index = 0; index < SpaceList.MAX_SPACES; index++) {
            assertTrue(list.add("https://space-" + index + ".example.com"));
        }

        assertFalse(list.add("https://overflow.example.com"));
        assertEquals(20, list.origins().size());
        assertTrue(list.add("HTTPS://SPACE-19.EXAMPLE.COM:443/chat"));
        assertEquals(20, list.origins().size());
        assertEquals("https://space-19.example.com", list.activeOrigin());
        assertThrows(
            IllegalArgumentException.class,
            () -> list.add("https://space-19.example.com:8443/chat")
        );
        assertEquals(20, list.origins().size());
        assertEquals("https://space-19.example.com", list.activeOrigin());
    }

    @Test
    public void jsonRoundTripPreservesOrderAndActiveOrigin() {
        SpaceList list = new SpaceList();
        list.add("https://first.example.com");
        list.add("https://second.example.com");
        list.add("https://third.example.com");
        list.switchTo("https://second.example.com");

        SpaceList restored = SpaceList.fromJson(list.toJson());
        assertEquals(list.origins(), restored.origins());
        assertEquals("https://second.example.com", restored.activeOrigin());
    }

    @Test
    public void jsonRoundTripKeepsAnEmptyActiveSelection() {
        SpaceList list = new SpaceList();
        list.add("https://first.example.com");
        list.add("https://second.example.com");
        list.forget("https://second.example.com");

        SpaceList restored = SpaceList.fromJson(list.toJson());
        assertEquals(list.origins(), restored.origins());
        assertNull(restored.activeOrigin());
    }

    @Test
    public void jsonDeduplicatesHostnamesKeepingTheFirstExactOrigin() {
        SpaceList restored = SpaceList.fromJson(
            "{\"origins\":[" +
                "\"http://localhost:7612\"," +
                "\"https://other.example.com\"," +
                "\"http://localhost:7613\"" +
                "],\"active\":\"http://localhost:7612\"}"
        );

        assertEquals(
            Arrays.asList("http://localhost:7612", "https://other.example.com"),
            restored.origins()
        );
        assertEquals("http://localhost:7612", restored.activeOrigin());
    }

    @Test
    public void jsonDropsAnActiveOriginThatWasNotSavedAfterDeduplication() {
        SpaceList restored = SpaceList.fromJson(
            "{\"origins\":[" +
                "\"http://localhost:7612\"," +
                "\"https://other.example.com\"," +
                "\"http://localhost:7613\"" +
                "],\"active\":\"http://localhost:7613\"}"
        );

        assertEquals(
            Arrays.asList("http://localhost:7612", "https://other.example.com"),
            restored.origins()
        );
        assertNull(restored.activeOrigin());
    }

    @Test
    public void savedOriginReturnsOnlyAnExactStoredOrigin() {
        SpaceList list = new SpaceList();
        list.add("HTTPS://SPACE.Example.COM:443/invite#secret");

        assertEquals("https://space.example.com", list.savedOrigin("https://space.example.com/chat"));
        assertNull(list.savedOrigin("https://space.example.com:8443"));
        assertFalse(list.contains("https://space.example.com:8443"));
    }

    @Test
    public void canonicalLocalRedirectReplacesTheOriginInPlace() {
        SpaceList list = new SpaceList();
        list.add("https://first.example.com");
        list.add("http://127.0.0.1:7612");
        list.switchTo("http://127.0.0.1:7612");

        assertTrue(list.replace("http://127.0.0.1:7612", "http://neha-abc123.localhost:7612"));
        assertEquals(
            Arrays.asList("https://first.example.com", "http://neha-abc123.localhost:7612"),
            list.origins()
        );
        assertEquals("http://neha-abc123.localhost:7612", list.activeOrigin());
    }

    @Test
    public void canonicalLocalRedirectCanMergeIntoAnExactSavedTarget() {
        SpaceList list = new SpaceList();
        list.add("http://127.0.0.1:7612");
        list.add("http://neha-abc123.localhost:7612");
        list.switchTo("http://127.0.0.1:7612");

        assertTrue(list.replace("http://127.0.0.1:7612", "http://neha-abc123.localhost:7612"));
        assertEquals(Collections.singletonList("http://neha-abc123.localhost:7612"), list.origins());
        assertEquals("http://neha-abc123.localhost:7612", list.activeOrigin());
    }

    @Test
    public void canonicalLocalRedirectRejectsASavedTargetHostnameOnAnotherPort() {
        SpaceList list = new SpaceList();
        list.add("http://127.0.0.1:7612");
        list.add("http://neha-abc123.localhost:7613");
        list.switchTo("http://127.0.0.1:7612");

        assertFalse(list.replace("http://127.0.0.1:7612", "http://neha-abc123.localhost:7612"));
        assertEquals(
            Arrays.asList("http://127.0.0.1:7612", "http://neha-abc123.localhost:7613"),
            list.origins()
        );
        assertEquals("http://127.0.0.1:7612", list.activeOrigin());
    }

    @Test
    public void hostnameConflictRejectsAnotherPortButNotTheExactSavedOrigin() {
        SpaceList list = new SpaceList();
        list.add("http://neha-abc123.localhost:7613");

        assertTrue(list.hasHostnameConflict("http://neha-abc123.localhost:7612/"));
        assertFalse(list.hasHostnameConflict("http://neha-abc123.localhost:7613/"));
        assertFalse(list.hasHostnameConflict("http://neha-def456.localhost:7612/"));
    }

    @Test
    public void legacyJsonWithoutMetadataLoadsWithNullMetadata() {
        SpaceList restored = SpaceList.fromJson(
            "{\"origins\":[\"https://space.example.com\"],\"active\":\"https://space.example.com\"}"
        );
        assertEquals(Collections.singletonList("https://space.example.com"), restored.origins());
        assertEquals("https://space.example.com", restored.activeOrigin());
        assertNull(restored.addressModeOf("https://space.example.com"));
        assertNull(restored.bootstrapOf("https://space.example.com"));
    }

    @Test
    public void metadataRoundTripsThroughJsonAndIsClearedWhenForgotten() {
        SpaceList list = new SpaceList();
        list.add("https://acme.example.com");
        list.add("https://solo.example.com");
        list.add("https://unknown.example.com");
        assertTrue(
            list.setBootstrap(
                "https://acme.example.com",
                SpaceBootstrap.of("https://acme.example.com", "subdomain", "https://example.com")
            )
        );
        assertTrue(
            list.setBootstrap(
                "https://solo.example.com",
                SpaceBootstrap.of("https://solo.example.com", "single_origin", null)
            )
        );

        SpaceList restored = SpaceList.fromJson(list.toJson());
        assertEquals("subdomain", restored.addressModeOf("https://acme.example.com"));
        assertEquals(
            "https://example.com",
            restored.bootstrapOf("https://acme.example.com").rootOrigin()
        );
        assertEquals("single_origin", restored.addressModeOf("https://solo.example.com"));
        assertNull(restored.bootstrapOf("https://solo.example.com").rootOrigin());
        assertNull(restored.addressModeOf("https://unknown.example.com"));
        assertNull(restored.bootstrapOf("https://unknown.example.com"));

        assertTrue(restored.forget("https://acme.example.com"));
        assertTrue(restored.add("https://acme.example.com"));
        assertNull(restored.addressModeOf("https://acme.example.com"));
        assertNull(restored.bootstrapOf("https://acme.example.com"));
    }

    @Test
    public void metadataRejectsSpoofedRootOriginOnWriteAndLoad() {
        SpaceList list = new SpaceList();
        list.add("https://acme.example.com");
        assertNull(SpaceBootstrap.of("https://acme.example.com", "subdomain", "https://evil.com"));
        assertNull(list.addressModeOf("https://acme.example.com"));
        assertNull(list.bootstrapOf("https://acme.example.com"));

        SpaceList restored = SpaceList.fromJson(
            "{\"origins\":[\"https://acme.example.com\"],\"active\":\"https://acme.example.com\"," +
                "\"metadata\":{\"https://acme.example.com\":{\"address_mode\":\"subdomain\"," +
                "\"root_origin\":\"https://evil.com\"}}}"
        );
        assertEquals(Collections.singletonList("https://acme.example.com"), restored.origins());
        assertNull(restored.addressModeOf("https://acme.example.com"));
        assertNull(restored.bootstrapOf("https://acme.example.com"));
    }

    @Test
    public void canonicalLocalRedirectMigratesSingleOriginMetadata() {
        SpaceList list = new SpaceList();
        list.add("http://127.0.0.1:7612");
        assertTrue(
            list.setBootstrap(
                "http://127.0.0.1:7612",
                SpaceBootstrap.of("http://127.0.0.1:7612", "single_origin", null)
            )
        );

        assertTrue(list.replace("http://127.0.0.1:7612", "http://neha-abc123.localhost:7612"));
        assertEquals("single_origin", list.addressModeOf("http://neha-abc123.localhost:7612"));
        assertNull(list.bootstrapOf("http://neha-abc123.localhost:7612").rootOrigin());
        assertNull(list.addressModeOf("http://127.0.0.1:7612"));
    }

    @Test
    public void directSpacesPersistTheirNameApartFromHostedTopology() {
        SpaceList list = new SpaceList();
        String peer = "https://27loajpwfzhrnydt.p2p.neha.invalid";
        assertTrue(list.add(peer));
        assertTrue(list.setDirect(peer, "  Home  "));
        assertTrue(list.isDirect(peer));
        assertEquals("Home", list.directName(peer));
        assertNull(list.addressModeOf(peer));
        assertTrue(list.deploymentRoots().isEmpty());
        assertFalse(list.isDirect("https://acme.example.com"));

        // The saved JSON keeps only the name; no token or target travels in it.
        String json = list.toJson();
        assertTrue(json, json.contains("\"direct\":true,\"name\":\"Home\""));
        assertFalse(json.contains("relay"));
        SpaceList restored = SpaceList.fromJson(json);
        assertTrue(restored.isDirect(peer));
        assertEquals("Home", restored.directName(peer));
        assertEquals(peer, restored.activeOrigin());

        // Forgetting drops the direct marker with the origin.
        assertTrue(restored.forget(peer));
        assertFalse(restored.isDirect(peer));
        assertNull(restored.directName(peer));
        assertFalse(restored.toJson().contains("direct"));
    }

    @Test
    public void directMarkersFollowTheRulesOfTheSavedList() {
        SpaceList list = new SpaceList();
        String peer = "https://27loajpwfzhrnydt.p2p.neha.invalid";
        // An unsaved origin cannot be marked.
        assertFalse(list.setDirect(peer, "Home"));
        list.add(peer);
        // A blank name is refused; a null name is the "unnamed" direct Space.
        assertFalse(list.setDirect(peer, "   "));
        assertTrue(list.setDirect(peer, null));
        assertTrue(list.isDirect(peer));
        assertNull(list.directName(peer));
        assertTrue(list.toJson().contains("\"name\":null"));
        assertFalse(list.setBootstrap(peer, SpaceBootstrap.of(peer, "single_origin", null)));
        assertFalse(list.refreshCatalogMetadata(peer, SpaceBootstrap.of(peer, "single_origin", null)));
        assertTrue(list.isDirect(peer));
        // A Space with hosted topology is never also direct.
        list.add("https://acme.example.com");
        list.setBootstrap("https://acme.example.com", SpaceBootstrap.of("https://acme.example.com", "single_origin", null));
        assertFalse(list.setDirect("https://acme.example.com", "Acme"));
        // A saved list that claims both keeps the hosted topology only.
        SpaceList damaged = SpaceList.fromJson(
            "{\"origins\":[\"https://acme.example.com\"],\"metadata\":{\"https://acme.example.com\":" +
                "{\"address_mode\":\"single_origin\",\"direct\":true,\"name\":\"Acme\"}}}"
        );
        assertEquals("single_origin", damaged.addressModeOf("https://acme.example.com"));
        assertFalse(damaged.isDirect("https://acme.example.com"));
        // The catalog sync never adds a direct Space and a direct marker never blocks one.
        assertFalse(list.addCatalogSpace(peer, SpaceBootstrap.of(peer, "single_origin", null)));
    }
}
