package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertTrue;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.List;
import java.util.Map;
import org.junit.Test;

/**
 * Rust producers and the Android pure-Java parsers share the golden JSON
 * payloads in {@code crates/neha/fixtures/cross-runtime-parity.json}. The Rust
 * suites assert each vector still equals the serialized wire DTO; these tests
 * assert every Android parser accepts the same bytes and keeps its contract.
 */
public class JsonPayloadContractTest {

    @Test
    public void pushPayloadGoldensParseAndMatchTheirFields() throws Exception {
        List<Object> push = JsonValues.array(payloads(), "push");
        assertNotNull("json_payloads.push", push);
        assertTrue(!push.isEmpty());
        for (Object item : push) {
            String json = (String) item;
            Map<String, Object> expected = JsonValues.parseObject(json);
            PushPayload payload = PushPayload.parse(json);
            assertNotNull("push payload golden: " + json, payload);
            assertEquals(JsonValues.string(expected, "kind"), payload.kind());
            assertEquals(JsonValues.string(expected, "title"), payload.title());
            assertEquals(JsonValues.string(expected, "url"), payload.url());
            assertEquals(JsonValues.string(expected, "tag"), payload.tag());
            assertEquals(JsonValues.string(expected, "actor"), payload.actor());
            assertTrue(payload.url().startsWith("/"));
            assertTrue(!payload.url().startsWith("//"));
        }
    }

    @Test
    public void hostConfigGoldenDrivesBootstrapAndOidcHandoff() throws Exception {
        String json = payload("host_config");
        SpaceBootstrap bootstrap = SpaceBootstrap.parse("https://launch.app.example.com", json);
        assertNotNull(bootstrap);
        assertEquals("subdomain", bootstrap.addressMode());
        assertEquals("https://app.example.com", bootstrap.rootOrigin());
        assertTrue(OidcHandoff.shouldUseCustomTabsForInvite(json));
        assertEquals("subdomain", OidcHandoff.extractAddressModeFromConfig(json));
    }

    @Test
    public void hostSpacesGoldenParsesCatalog() throws Exception {
        List<SpaceCatalog.Entry> entries = SpaceCatalog.parse(payload("host_spaces"));
        assertNotNull(entries);
        assertEquals(1, entries.size());
        SpaceCatalog.Entry entry = entries.get(0);
        assertEquals("launch", entry.address);
        assertEquals("Launch", entry.name);
        assertEquals("active", entry.status);
        assertEquals("https://launch.app.example.com/", entry.url);
    }

    @Test
    public void connectAndInvitationGoldensParse() throws Exception {
        OidcHandoff.ConnectStart start = OidcHandoff.parseConnectStart(payload("connect_start"));
        assertNotNull(start);
        assertEquals("device-1", start.device());
        assertEquals("ABCD-1234", start.code());
        assertEquals(600, start.expiresInSecs());
        assertEquals(5000, start.intervalMs());
        assertEquals("pending", OidcHandoff.parsePollStatus(payload("connect_poll")));
        assertEquals(
            "https://launch.app.example.com/",
            OidcHandoff.resolveInvitationTarget(
                "https://app.example.com",
                "subdomain",
                payload("invitation_lookup")
            )
        );
    }

    @Test
    public void updateManifestGoldenParses() throws Exception {
        UpdateManifest manifest = UpdateManifest.parse(payload("update_manifest"));
        assertEquals("2026.12.0", manifest.version());
        assertEquals(261200099, manifest.versionCode());
        assertEquals(24, manifest.minSdk());
        assertEquals("Neha-2026.12.0-release.apk", manifest.apk());
        assertEquals(2688L, manifest.size());
        assertEquals(
            "7094354201f0abe57a4adf91304ba7ab94becbd093ecab06312194a9a59641d0",
            manifest.sha256()
        );
    }

    @Test
    public void relayGoldensParse() throws Exception {
        PushRelayProtocol.PushStatus status = PushRelayProtocol.parsePushStatus(
            payload("relay_push_status")
        );
        assertNotNull(status);
        assertEquals(
            "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY",
            status.vapidKey
        );
        assertEquals("https://relay.example.com/api/push-relay", status.relayUrl);

        PushRelayProtocol.CreatedChannel channel = PushRelayProtocol.parseCreatedChannel(
            payload("relay_created_channel")
        );
        assertNotNull(channel);
        assertEquals("abcdefghijklmnop", channel.channelId);
        assertEquals(
            "https://relay.example.com/api/push-relay/push/abcdefghijklmnop",
            channel.pushUrl
        );
        assertEquals("tok_1234567890abcdef", channel.streamToken);

        PushRelayProtocol.RelayMessage message = PushRelayProtocol.parseMessage(
            payload("relay_message")
        );
        assertNotNull(message);
        assertEquals("msg-1", message.id);
        assertEquals("abcdefghijklmnop", message.channelId);
        assertEquals("hello", new String(message.payload, StandardCharsets.UTF_8));
        assertEquals("aes128gcm", message.encoding);
        assertEquals(300L, message.ttl);
        assertEquals(1767225600000000L, message.createdAt);
        assertEquals(1767225900000000L, message.expiresAt);

        List<PushRelayProtocol.RelayMessage> polled = PushRelayProtocol.parsePollResponse(
            payload("relay_poll")
        );
        assertNotNull(polled);
        assertEquals(1, polled.size());
        assertEquals("msg-1", polled.get(0).id);
    }

    private static String payload(String name) throws Exception {
        String value = JsonValues.string(payloads(), name);
        assertNotNull("json_payloads." + name, value);
        return value;
    }

    private static Map<String, Object> payloads() throws Exception {
        Map<String, Object> fixture = JsonValues.parseObject(loadFixture());
        Map<String, Object> payloads = JsonValues.object(fixture, "json_payloads");
        assertNotNull("json_payloads", payloads);
        return payloads;
    }

    private static String loadFixture() throws IOException {
        File dir = new File(System.getProperty("user.dir")).getAbsoluteFile();
        while (dir != null) {
            File candidate = new File(dir, "crates/neha/fixtures/cross-runtime-parity.json");
            if (candidate.isFile()) {
                return new String(Files.readAllBytes(candidate.toPath()), StandardCharsets.UTF_8);
            }
            dir = dir.getParentFile();
        }
        throw new IOException("could not locate crates/neha/fixtures/cross-runtime-parity.json");
    }
}
