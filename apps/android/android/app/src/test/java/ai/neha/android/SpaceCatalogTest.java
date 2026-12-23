package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import org.junit.Test;

public class SpaceCatalogTest {

    private static final String ROOT = "https://hosted.example.com";

    private static String catalog(String... spaces) {
        return "{\"spaces\":[" + String.join(",", spaces) + "],\"role\":\"owner\"}";
    }

    private static String row(String address, String name, String status, String url) {
        StringBuilder json = new StringBuilder("{\"id\":\"space-id\",\"address\":");
        if (address == null) json.append("null"); else json.append('"').append(address).append('"');
        json.append(",\"name\":\"").append(name).append("\",\"status\":\"").append(status).append('"');
        if (url != null) json.append(",\"url\":\"").append(url).append('"');
        return json.append(",\"role\":\"member\"}").toString();
    }

    private static SpaceList hostedListWithSubdomainRoot() {
        SpaceList list = new SpaceList();
        list.add("https://team.hosted.example.com");
        list.setBootstrap(
            "https://team.hosted.example.com",
            SpaceBootstrap.of(
                "https://team.hosted.example.com",
                SpaceBootstrap.MODE_SUBDOMAIN,
                ROOT
            )
        );
        return list;
    }

    @Test
    public void parsesTheCatalogAndToleratesUnknownFields() {
        List<SpaceCatalog.Entry> spaces = SpaceCatalog.parse(
            catalog(
                row("team", "Team", "active", ROOT + "/"),
                "{\"address\":\"ops\",\"status\":\"active\",\"extra\":{\"nested\":[1,2]}}"
            )
        );
        assertNotNull(spaces);
        assertEquals(2, spaces.size());
        assertEquals("team", spaces.get(0).address);
        assertEquals("Team", spaces.get(0).name);
        assertEquals("active", spaces.get(0).status);
        assertEquals(ROOT + "/", spaces.get(0).url);
        assertEquals("ops", spaces.get(1).address);
        assertNull(spaces.get(1).url);

        assertNull(SpaceCatalog.parse("not json"));
        assertNull(SpaceCatalog.parse("{\"spaces\":\"nope\"}"));
        assertNull(SpaceCatalog.parse("{}"));
        StringBuilder tooMany = new StringBuilder("{\"spaces\":[");
        for (int index = 0; index <= SpaceCatalog.MAX_ENTRIES; index++) {
            if (index > 0) tooMany.append(',');
            tooMany.append(row("space-" + index, "S", "active", null));
        }
        assertNull(SpaceCatalog.parse(tooMany.append("]}").toString()));
    }

    @Test
    public void deploymentRootsComeOnlyFromVerifiedHostedMetadata() {
        SpaceList list = hostedListWithSubdomainRoot();
        list.add("https://single.example.com");
        list.setBootstrap(
            "https://single.example.com",
            SpaceBootstrap.of("https://single.example.com", SpaceBootstrap.MODE_SINGLE_ORIGIN, null)
        );
        list.add("https://legacy.example.com");
        list.add("http://localhost:7612");

        assertEquals(
            Arrays.asList(ROOT, "https://single.example.com"),
            SpaceCatalog.deploymentRoots(list)
        );
        assertTrue(list.isSingleOriginRoot("https://single.example.com"));
        assertFalse(list.isSingleOriginRoot(ROOT));
    }

    @Test
    public void mergeAddsOnlyActiveSpacesAndKeepsTheSavedActiveSpace() {
        SpaceList list = new SpaceList();
        list.add("https://team.hosted.example.com");
        list.setBootstrap(
            "https://team.hosted.example.com",
            SpaceBootstrap.of(
                "https://team.hosted.example.com",
                SpaceBootstrap.MODE_SUBDOMAIN,
                ROOT
            )
        );
        boolean changed = SpaceCatalog.merge(
            list,
            ROOT,
            catalog(
                row("team", "Team", "active", null),
                row("old", "Old", "disabled", null),
                row("ops", "Ops", "active", null)
            )
        );
        assertTrue(changed);
        assertEquals(
            Arrays.asList("https://team.hosted.example.com", "https://ops.hosted.example.com"),
            list.origins()
        );
        assertEquals("https://team.hosted.example.com", list.activeOrigin());
        assertEquals(
            SpaceBootstrap.MODE_SUBDOMAIN,
            list.addressModeOf("https://ops.hosted.example.com")
        );
        assertEquals(ROOT, list.rootOriginOf("https://ops.hosted.example.com"));
        assertTrue(list.isCatalogOrigin("https://ops.hosted.example.com"));
        // A Space the User added stays a user Space.
        assertFalse(list.isCatalogOrigin("https://team.hosted.example.com"));
        // The same answer changes nothing a second time.
        assertFalse(
            SpaceCatalog.merge(
                list,
                ROOT,
                catalog(
                    row("team", "Team", "active", null),
                    row("ops", "Ops", "active", null)
                )
            )
        );
    }

    @Test
    public void aDroppedCatalogSpaceLeavesWhileAUserSpaceStaysAndDismissalWins() {
        SpaceList list = new SpaceList();
        assertTrue(
            SpaceCatalog.merge(
                list,
                ROOT,
                catalog(row("ops", "Ops", "active", null), row("team", "Team", "active", null))
            )
        );
        assertEquals(
            Arrays.asList("https://ops.hosted.example.com", "https://team.hosted.example.com"),
            list.origins()
        );

        // The deployment drops ops: the catalog-managed row leaves.
        assertTrue(SpaceCatalog.merge(list, ROOT, catalog(row("team", "Team", "active", null))));
        assertEquals(Collections.singletonList("https://team.hosted.example.com"), list.origins());

        // A user-added team Space survives a catalog that no longer lists it.
        SpaceList userList = new SpaceList();
        userList.add("https://team.hosted.example.com");
        userList.setBootstrap(
            "https://team.hosted.example.com",
            SpaceBootstrap.of(
                "https://team.hosted.example.com",
                SpaceBootstrap.MODE_SUBDOMAIN,
                ROOT
            )
        );
        assertTrue(SpaceCatalog.merge(userList, ROOT, catalog(row("ops", "Ops", "active", null))));
        assertTrue(userList.contains("https://team.hosted.example.com"));
        assertTrue(userList.contains("https://ops.hosted.example.com"));
        // Dropping ops later leaves the user-added team Space listed.
        assertTrue(SpaceCatalog.merge(userList, ROOT, catalog()));
        assertTrue(userList.contains("https://team.hosted.example.com"));
        assertFalse(userList.contains("https://ops.hosted.example.com"));

        // Removing a catalog Space keeps it dismissed across later syncs.
        SpaceList dismissed = new SpaceList();
        assertTrue(
            SpaceCatalog.merge(dismissed, ROOT, catalog(row("ops", "Ops", "active", null)))
        );
        assertTrue(dismissed.forget("https://ops.hosted.example.com"));
        assertTrue(dismissed.isDismissed("https://ops.hosted.example.com"));
        assertFalse(SpaceCatalog.merge(dismissed, ROOT, catalog(row("ops", "Ops", "active", null))));
        assertTrue(dismissed.origins().isEmpty());
    }

    @Test
    public void singleOriginCatalogNeverAddsSubdomainsAndHealsRows() {
        SpaceList list = new SpaceList();
        list.add("https://deploy.example.com");
        list.setBootstrap(
            "https://deploy.example.com",
            SpaceBootstrap.of(
                "https://deploy.example.com",
                SpaceBootstrap.MODE_SINGLE_ORIGIN,
                null
            )
        );
        assertFalse(
            SpaceCatalog.merge(
                list,
                "https://deploy.example.com",
                catalog(
                    row("default", "Default", "active", "https://deploy.example.com/")
                )
            )
        );
        assertEquals(
            Collections.singletonList("https://deploy.example.com"),
            list.origins()
        );

        // A stale subdomain row under a SingleOrigin root is healed away.
        SpaceList stale = new SpaceList();
        stale.add("https://deploy.example.com");
        stale.setBootstrap(
            "https://deploy.example.com",
            SpaceBootstrap.of("https://deploy.example.com", SpaceBootstrap.MODE_SINGLE_ORIGIN, null)
        );
        assertFalse(
            SpaceCatalog.merge(
                stale,
                "https://deploy.example.com",
                catalog(row("team", "Team", "active", null))
            )
        );
        assertFalse(stale.contains("https://team.deploy.example.com"));
        assertEquals(Collections.singletonList("https://deploy.example.com"), stale.origins());
    }

    @Test
    public void invalidCatalogAnswersLeaveTheListUntouched() {
        SpaceList list = hostedListWithSubdomainRoot();
        List<String> before = list.origins();
        assertFalse(SpaceCatalog.merge(list, ROOT, "not json"));
        assertFalse(
            SpaceCatalog.merge(list, ROOT, catalog(row("bad address", "Bad", "active", null)))
        );
        assertFalse(
            SpaceCatalog.merge(list, ROOT, catalog(row("a.b", "Dot", "active", null)))
        );
        assertFalse(SpaceCatalog.merge(list, "not a root", catalog(row("ops", "Ops", "active", null))));
        assertEquals(before, list.origins());
    }

    @Test
    public void theSpaceCapStopsCatalogAdditionsButKeepsExistingRows() {
        SpaceList list = new SpaceList();
        for (int index = 0; index < SpaceList.MAX_SPACES - 1; index++) {
            list.add("https://space-" + index + ".other.example.com");
        }
        assertTrue(
            SpaceCatalog.merge(
                list,
                ROOT,
                catalog(row("one", "One", "active", null), row("two", "Two", "active", null))
            )
        );
        assertEquals(SpaceList.MAX_SPACES, list.origins().size());
        assertTrue(list.contains("https://one.hosted.example.com"));
        assertFalse(list.contains("https://two.hosted.example.com"));
    }

    @Test
    public void catalogAndDismissedFlagsSurviveTheJsonRoundTrip() {
        SpaceList list = new SpaceList();
        assertTrue(
            SpaceCatalog.merge(
                list,
                ROOT,
                catalog(
                    row("team", "Team", "active", null),
                    row("ops", "Ops", "active", null)
                )
            )
        );
        assertTrue(list.forget("https://ops.hosted.example.com"));

        SpaceList restored = SpaceList.fromJson(list.toJson());
        assertEquals(
            Collections.singletonList("https://team.hosted.example.com"),
            restored.origins()
        );
        assertTrue(restored.isCatalogOrigin("https://team.hosted.example.com"));
        assertTrue(restored.isDismissed("https://ops.hosted.example.com"));
        assertFalse(
            SpaceCatalog.merge(
                restored,
                ROOT,
                catalog(
                    row("team", "Team", "active", null),
                    row("ops", "Ops", "active", null)
                )
            )
        );
        assertEquals(
            Collections.singletonList("https://team.hosted.example.com"),
            restored.origins()
        );
    }

    @Test
    public void subdomainOriginsFollowTheDeploymentRootSchemeAndPort() {
        assertEquals(
            "https://team.hosted.example.com",
            SpaceBootstrap.subdomainOrigin(ROOT, "team")
        );
        assertEquals(
            "http://team.localhost:7612",
            SpaceBootstrap.subdomainOrigin("http://localhost:7612", "team")
        );
        assertNull(SpaceBootstrap.subdomainOrigin(ROOT, "team.other"));
        assertNull(SpaceBootstrap.subdomainOrigin(ROOT, ""));
        assertNull(SpaceBootstrap.subdomainOrigin("https://hosted.example.com/console", "team"));
    }

    @Test
    public void mergeTracksCustomDomainSpacesPersistsFlagAndBlocksCrossRootHijack() {
        String rootA = "https://neha.qa.17usoft.com";
        String rootB = "https://other.example.com";
        String custom = "https://neha-travel.qa.17usoft.com";

        SpaceList list = new SpaceList();
        assertTrue(
            SpaceCatalog.merge(
                list,
                rootA,
                catalog(row("default", "Travel", "active", custom + "/"))
            )
        );
        assertTrue(list.contains(custom));
        assertEquals(rootA, list.rootOriginOf(custom));
        assertTrue(list.isCustomDomainOrigin(custom));
        assertTrue(list.customDomainOriginsForRoot(rootA).contains(custom));

        // JSON persistence preserves custom_domain and root_origin.
        SpaceList restored = SpaceList.fromJson(list.toJson());
        assertEquals(rootA, restored.rootOriginOf(custom));
        assertTrue(restored.isCustomDomainOrigin(custom));
        assertTrue(restored.customDomainOriginsForRoot(rootA).contains(custom));

        // Another deployment root cannot claim a Space already owned by rootA.
        assertFalse(
            SpaceCatalog.merge(
                restored,
                rootB,
                catalog(row("spoof", "Spoof", "active", custom + "/"))
            )
        );
        assertEquals(rootA, restored.rootOriginOf(custom));
        assertTrue(restored.customDomainOriginsForRoot(rootB).isEmpty());

        // Nor can a catalog hijack an already-saved SingleOrigin or unstamped Space.
        SpaceList protectedList = new SpaceList();
        protectedList.add("https://solo.example.com");
        protectedList.setBootstrap(
            "https://solo.example.com",
            SpaceBootstrap.of("https://solo.example.com", SpaceBootstrap.MODE_SINGLE_ORIGIN, null)
        );
        protectedList.add("https://manual.example.com");
        assertFalse(
            SpaceCatalog.merge(
                protectedList,
                rootB,
                catalog(
                    row("solo", "Hijack", "active", "https://solo.example.com/"),
                    row("manual", "Hijack", "active", "https://manual.example.com/")
                )
            )
        );
        assertNull(protectedList.rootOriginOf("https://solo.example.com"));
        assertTrue(protectedList.isSingleOriginRoot("https://solo.example.com"));
        assertNull(protectedList.rootOriginOf("https://manual.example.com"));

        // Switching back to the built-in subdomain removes the old custom-domain catalog row.
        assertTrue(
            SpaceCatalog.merge(
                restored,
                rootA,
                catalog(row("default", "Travel", "active", "https://default.neha.qa.17usoft.com/"))
            )
        );
        assertFalse(restored.contains(custom));
        assertTrue(restored.contains("https://default.neha.qa.17usoft.com"));
        assertFalse(restored.isCustomDomainOrigin("https://default.neha.qa.17usoft.com"));
    }
}
