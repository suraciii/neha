package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Base64;
import java.util.Collections;
import java.util.List;
import org.junit.Test;

public class PushRelayProtocolTest {

    private static PushRelayProtocol.ChannelBinding binding(String origin, String relay, String id) {
        return new PushRelayProtocol.ChannelBinding(origin, relay, id, "token-" + id);
    }

    @Test
    public void parsesPushStatusAndNormalizesRelayUrl() {
        PushRelayProtocol.PushStatus status = PushRelayProtocol.parsePushStatus(
            "{\"key\":\"vapid\",\"muted\":false,\"relay_url\":\"https://neha.example.com/api/push-relay/\"}"
        );
        assertNotNull(status);
        assertEquals("vapid", status.vapidKey);
        assertEquals("https://neha.example.com/api/push-relay", status.relayUrl);
        assertEquals(
            "https://neha.example.com",
            PushRelayProtocol.relayOrigin(status.relayUrl)
        );

        PushRelayProtocol.PushStatus withoutRelay = PushRelayProtocol.parsePushStatus(
            "{\"key\":\"vapid\",\"muted\":true}"
        );
        assertNotNull(withoutRelay);
        assertNull(withoutRelay.relayUrl);

        assertNull(PushRelayProtocol.parsePushStatus("{not-json}"));
        assertNull(PushRelayProtocol.parsePushStatus(null));
        assertNull(PushRelayProtocol.normalizeRelayUrl("http://neha.example.com/api/push-relay"));
        assertNull(PushRelayProtocol.normalizeRelayUrl("https://neha.example.com/api/push-relay?x=1"));
        assertNull(PushRelayProtocol.normalizeRelayUrl("https://user:pass@neha.example.com/api"));
        assertNull(PushRelayProtocol.normalizeRelayUrl("https://neha.example.com/api#frag"));
        assertNull(PushRelayProtocol.normalizeRelayUrl(""));
        assertNull(PushRelayProtocol.normalizeRelayUrl(null));

        PushRelayProtocol.PushStatus badRelay = PushRelayProtocol.parsePushStatus(
            "{\"key\":\"vapid\",\"relay_url\":\"http://localhost:7612/api/push-relay\"}"
        );
        assertNotNull(badRelay);
        assertNull(badRelay.relayUrl);
    }

    @Test
    public void parsesCreatedChannelAndRejectsIncompleteCapabilities() {
        PushRelayProtocol.CreatedChannel created = PushRelayProtocol.parseCreatedChannel(
            "{\"channel_id\":\"abcdefghijklmnop\",\"push_url\":\"https://neha.example.com/api/push-relay/push/abcdefghijklmnop\",\"stream_token\":\"secret-token\"}"
        );
        assertNotNull(created);
        assertEquals("abcdefghijklmnop", created.channelId);
        assertEquals("secret-token", created.streamToken);
        assertEquals(
            "https://neha.example.com/api/push-relay/push/abcdefghijklmnop",
            created.pushUrl
        );
        assertNull(PushRelayProtocol.parseCreatedChannel(null));
        assertNull(PushRelayProtocol.parseCreatedChannel("{not-json}"));
        assertNull(PushRelayProtocol.parseCreatedChannel("{\"channel_id\":\"short\",\"push_url\":\"https://neha.example.com/p\",\"stream_token\":\"t\"}"));
        assertNull(PushRelayProtocol.parseCreatedChannel("{\"channel_id\":\"abcdefghijklmnop\",\"push_url\":\"http://neha.example.com/p\",\"stream_token\":\"t\"}"));
        assertNull(PushRelayProtocol.parseCreatedChannel("{\"channel_id\":\"abcdefghijklmnop\",\"push_url\":\"https://neha.example.com/p\"}"));
        assertNull(PushRelayProtocol.parseCreatedChannel("{\"channel_id\":\"abcdefghijklmnop\",\"push_url\":\"https://neha.example.com/p\",\"stream_token\":\"\"}"));
    }

    @Test
    public void sseParserHandlesHeartbeatsShutdownAndMultilineDataAcrossChunks() throws Exception {
        PushRelayProtocol.SseParser parser = new PushRelayProtocol.SseParser();
        List<PushRelayProtocol.SseEvent> events = new ArrayList<>();
        String wire =
            ": keepalive\r\n\r\n" +
            "id: 1\nevent: message\ndata: {\"a\":1}\ndata: {\"b\":2}\n\n" +
            ": shutdown\n\n";
        byte[] bytes = wire.getBytes(StandardCharsets.UTF_8);
        for (int index = 0; index < bytes.length; index++) {
            parser.feed(bytes, index, 1, events);
        }
        assertEquals(3, events.size());
        assertTrue(events.get(0).isComment());
        assertEquals("keepalive", events.get(0).comment.trim());
        PushRelayProtocol.SseEvent message = events.get(1);
        assertFalse(message.isComment());
        assertTrue(message.isMessage());
        assertEquals("message", message.event);
        assertEquals("{\"a\":1}\n{\"b\":2}", message.data);
        assertTrue(events.get(2).isShutdown());
    }

    @Test
    public void sseParserDecodesUtf8SplitAcrossChunksAndRejectsOversizedFrames() throws Exception {
        PushRelayProtocol.SseParser parser = new PushRelayProtocol.SseParser();
        List<PushRelayProtocol.SseEvent> events = new ArrayList<>();
        byte[] payload = "data: \u4f60\u597d\n\n".getBytes(StandardCharsets.UTF_8);
        parser.feed(payload, 0, payload.length, events);
        assertEquals(1, events.size());
        assertEquals("\u4f60\u597d", events.get(0).data);

        PushRelayProtocol.SseParser bounded = new PushRelayProtocol.SseParser();
        StringBuilder huge = new StringBuilder("data: ");
        for (int index = 0; index < PushRelayProtocol.MAX_SSE_FRAME_BYTES; index++) {
            huge.append('a');
        }
        huge.append("\n\n");
        assertThrows(
            PushRelayProtocol.SseParseException.class,
            () -> bounded.feed(huge.toString(), new ArrayList<>())
        );
    }

    @Test
    public void parsesRelayMessagesAndPollAnswersWithLimits() {
        byte[] ciphertext = new byte[64];
        Arrays.fill(ciphertext, (byte) 7);
        String payload = Base64.getEncoder().encodeToString(ciphertext);
        String json =
            "{\"id\":\"m1\",\"channel_id\":\"abcdefghijklmnop\",\"payload\":\"" + payload + "\"," +
            "\"encoding\":\"aes128gcm\",\"ttl\":60,\"created_at\":1,\"expires_at\":2}";
        PushRelayProtocol.RelayMessage message = PushRelayProtocol.parseMessage(json);
        assertNotNull(message);
        assertEquals("m1", message.id);
        assertEquals("abcdefghijklmnop", message.channelId);
        assertTrue(Arrays.equals(ciphertext, message.payload));
        assertEquals(60L, message.ttl);

        assertNull(PushRelayProtocol.parseMessage("{\"id\":\"m1\",\"channel_id\":\"short\",\"payload\":\"" + payload + "\",\"encoding\":\"aes128gcm\"}"));
        assertNull(PushRelayProtocol.parseMessage("{\"id\":\"m1\",\"channel_id\":\"abcdefghijklmnop\",\"payload\":\"" + payload + "\",\"encoding\":\"gzip\"}"));
        assertNull(PushRelayProtocol.parseMessage("{\"id\":\"m1\",\"channel_id\":\"abcdefghijklmnop\",\"payload\":\"***\",\"encoding\":\"aes128gcm\"}"));
        assertNull(PushRelayProtocol.parseMessage("not json"));

        List<PushRelayProtocol.RelayMessage> poll = PushRelayProtocol.parsePollResponse(
            "{\"messages\":[" + json + ",{\"bad\":true}]}"
        );
        assertNotNull(poll);
        assertEquals(1, poll.size());
        assertNull(PushRelayProtocol.parsePollResponse("{}"));
        assertNull(PushRelayProtocol.parsePollResponse("[]"));
    }

    @Test
    public void mergesSpacesByRelayUrlAndSplitsAtSixteenChannels() {
        String relay = "https://neha.example.com/api/push-relay";
        List<PushRelayProtocol.ChannelBinding> bindings = new ArrayList<>();
        bindings.add(binding("https://a.example.com", relay, "channelaaaaaaaaa"));
        bindings.add(binding("https://b.example.com", relay, "channelbbbbbbbbb"));
        bindings.add(binding("https://c.example.com", "https://other.example.com/api/push-relay", "channelccccccccc"));
        bindings.add(binding("https://a.example.com", relay, "channelaaaaaaaaa"));
        bindings.add(new PushRelayProtocol.ChannelBinding("https://d.example.com", "http://insecure", "channelddddddddd", "t"));
        bindings.add(new PushRelayProtocol.ChannelBinding("https://e.example.com", relay, "channel invalid", "t"));
        bindings.add(new PushRelayProtocol.ChannelBinding("https://f.example.com", relay, "channelfffffffff", ""));

        List<PushRelayProtocol.StreamGroup> groups = PushRelayProtocol.streamGroups(bindings);
        assertEquals(2, groups.size());
        assertEquals(relay, groups.get(0).relayUrl);
        assertEquals(2, groups.get(0).channels.size());
        assertEquals("https://a.example.com", groups.get(0).channels.get(0).origin);
        assertEquals("channelbbbbbbbbb", groups.get(0).channels.get(1).channelId);
        assertEquals("https://other.example.com/api/push-relay", groups.get(1).relayUrl);
        assertNotNull(groups.get(0).channel("channelaaaaaaaaa"));
        assertNull(groups.get(0).channel("channelccccccccc"));

        List<PushRelayProtocol.ChannelBinding> many = new ArrayList<>();
        for (int index = 0; index < 20; index++) {
            String id = String.format("channel%09d", index);
            many.add(binding("https://a.example.com", relay, id));
        }
        List<PushRelayProtocol.StreamGroup> split = PushRelayProtocol.streamGroups(many);
        assertEquals(2, split.size());
        assertEquals(PushRelayProtocol.MAX_STREAM_CHANNELS, split.get(0).channels.size());
        assertEquals(4, split.get(1).channels.size());
    }

    @Test
    public void buildsChannelBodiesWithJsonEscaping() {
        PushRelayProtocol.ChannelBinding first = new PushRelayProtocol.ChannelBinding(
            "https://a.example.com",
            "https://neha.example.com/api/push-relay",
            "channelaaaaaaaaa",
            "to\"ken"
        );
        String stream = PushRelayProtocol.buildStreamBody(Collections.singletonList(first));
        assertEquals(
            "{\"channels\":[{\"channel_id\":\"channelaaaaaaaaa\",\"stream_token\":\"to\\\"ken\"}]}",
            stream
        );
        String poll = PushRelayProtocol.buildPollBody(Collections.singletonList(first));
        assertEquals(stream, poll);
        assertEquals(
            "{\"stream_token\":\"to\\\"ken\"}",
            PushRelayProtocol.buildDeleteChannelBody("to\"ken")
        );
        assertEquals("{\"channels\":[]}", PushRelayProtocol.buildStreamBody(null));
    }

    @Test
    public void batchesAcknowledgementsByChannelAndMessageLimits() {
        String channel = "channelaaaaaaaaa";
        List<PushRelayProtocol.Ack> acks = new ArrayList<>();
        for (int index = 0; index < PushRelayProtocol.MAX_ACK_IDS + 5; index++) {
            acks.add(new PushRelayProtocol.Ack(channel, "token", "m" + index));
        }
        acks.add(new PushRelayProtocol.Ack(channel, "token", "m0"));
        acks.add(new PushRelayProtocol.Ack("bad", "token", "m"));
        List<String> bodies = PushRelayProtocol.buildAckBodies(acks);
        assertEquals(2, bodies.size());
        assertTrue(bodies.get(0).contains("\"message_ids\":[\"m0\""));
        assertFalse(bodies.get(0).contains("\"m" + PushRelayProtocol.MAX_ACK_IDS + "\""));
        assertTrue(bodies.get(1).contains("\"m" + PushRelayProtocol.MAX_ACK_IDS + "\""));
        assertFalse(bodies.get(0).contains("\"m0\",\"m0\""));

        List<PushRelayProtocol.Ack> manyChannels = new ArrayList<>();
        for (int index = 0; index < PushRelayProtocol.MAX_STREAM_CHANNELS + 2; index++) {
            manyChannels.add(
                new PushRelayProtocol.Ack(
                    String.format("channel%09d", index),
                    "token",
                    "m" + index
                )
            );
        }
        List<String> channelBodies = PushRelayProtocol.buildAckBodies(manyChannels);
        assertEquals(2, channelBodies.size());
        assertTrue(PushRelayProtocol.buildAckBodies(Collections.<PushRelayProtocol.Ack>emptyList()).isEmpty());
    }

    @Test
    public void boundsAcknowledgementBodiesByTheServerByteLimit() {
        StringBuilder token = new StringBuilder();
        for (int index = 0; index < 400; index++) token.append('t');
        StringBuilder idPrefix = new StringBuilder();
        for (int index = 0; index < 80; index++) idPrefix.append('x');
        List<PushRelayProtocol.Ack> acks = new ArrayList<>();
        for (int channel = 0; channel < 3; channel++) {
            String channelId = String.format("channel%09d", channel);
            for (int index = 0; index < 120; index++) {
                acks.add(
                    new PushRelayProtocol.Ack(
                        channelId,
                        token.toString(),
                        idPrefix.toString() + index
                    )
                );
            }
        }
        List<String> bodies = PushRelayProtocol.buildAckBodies(acks);
        assertTrue(bodies.size() > 1);
        for (String body : bodies) {
            assertTrue(
                body.getBytes(StandardCharsets.UTF_8).length
                    <= PushRelayProtocol.MAX_ACK_BODY_BYTES
            );
            assertTrue(body.startsWith("{\"channels\":["));
            assertTrue(body.endsWith("]}"));
        }
        assertTrue(bodies.get(0).contains("\"" + idPrefix + "0\""));
    }

    @Test
    public void pinsDeploymentRelaysAndRejectsForeignRelays() {
        assertEquals(
            "https://host.example.com/api/push-relay",
            PushRelayProtocol.pinnedDeploymentRelayUrl(
                "https://host.example.com/api/push-relay",
                "https://host.example.com"
            )
        );
        assertNull(
            PushRelayProtocol.pinnedDeploymentRelayUrl(
                "https://custom.example.com/api/push-relay",
                "https://host.example.com"
            )
        );
        assertNull(
            PushRelayProtocol.pinnedDeploymentRelayUrl(
                "https://host.example.com/api/push-relay",
                null
            )
        );
        assertNull(
            PushRelayProtocol.pinnedDeploymentRelayUrl(
                "https://host.example.com/other",
                "https://host.example.com"
            )
        );
    }

    @Test
    public void normalizesACustomRelayUrlToTheCanonicalPushRelayBase() {
        assertEquals(
            "https://relay.example.com/api/push-relay",
            PushRelayProtocol.normalizeCustomRelayUrl("https://relay.example.com")
        );
        assertEquals(
            "https://relay.example.com/api/push-relay",
            PushRelayProtocol.normalizeCustomRelayUrl(" https://relay.example.com/ ")
        );
        assertEquals(
            "https://relay.example.com/api/push-relay",
            PushRelayProtocol.normalizeCustomRelayUrl(
                "https://relay.example.com/api/push-relay/"
            )
        );
        assertEquals(
            "https://relay.example.com:8443/api/push-relay",
            PushRelayProtocol.normalizeCustomRelayUrl("https://relay.example.com:8443")
        );
        assertEquals(
            "https://relay.example.com/api/push-relay",
            PushRelayProtocol.normalizeCustomRelayUrl("https://relay.example.com:443/")
        );
        assertNull(PushRelayProtocol.normalizeCustomRelayUrl("http://relay.example.com"));
        assertNull(
            PushRelayProtocol.normalizeCustomRelayUrl("https://relay.example.com/other")
        );
        assertNull(PushRelayProtocol.normalizeCustomRelayUrl("https://user:pass@relay.example.com"));
        assertNull(PushRelayProtocol.normalizeCustomRelayUrl(""));
        assertNull(PushRelayProtocol.normalizeCustomRelayUrl(null));
    }

    @Test
    public void relayOriginDropsTheDefaultHttpsPort() {
        assertEquals(
            "https://neha.example.com",
            PushRelayProtocol.relayOrigin("https://neha.example.com:443/api/push-relay")
        );
        assertEquals(
            "https://neha.example.com:8443",
            PushRelayProtocol.relayOrigin("https://neha.example.com:8443/api/push-relay")
        );
    }
}
