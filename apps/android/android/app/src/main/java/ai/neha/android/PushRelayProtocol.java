package ai.neha.android;

import java.io.ByteArrayOutputStream;
import java.net.URI;
import java.net.URISyntaxException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.regex.Pattern;

/**
 * Pure Java 8 protocol engine for the built-in Push Relay client.
 *
 * <p>Parses {@code GET /api/push} (the advertised {@code relay_url}), decodes
 * Server-Sent Events (keep-alive and shutdown comments, multi-line data, and a
 * bounded frame size), parses relayed ciphertext messages and poll answers,
 * merges several Spaces that share one relay into a single stream request, and
 * batches acknowledgements under the server's per-request limits.
 */
final class PushRelayProtocol {

    static final int MAX_STREAM_CHANNELS = 16;
    static final int MAX_ACK_IDS = 256;
    static final int MAX_SSE_FRAME_BYTES = 64 * 1024;
    static final int MAX_SSE_LINE_BYTES = 32 * 1024;
    static final int MAX_PAYLOAD_BYTES = 16 * 1024;
    static final int MAX_TOKEN_CHARS = 512;
    static final int MAX_MESSAGE_ID_CHARS = 256;
    static final int MAX_ACK_BODY_BYTES = 16 * 1024;
    static final String ENCODING_AES128GCM = "aes128gcm";

    private static final Pattern CHANNEL_ID = Pattern.compile("^[A-Za-z0-9_-]{16,64}$");

    private PushRelayProtocol() {}

    /** The built-in Push Relay facts {@code GET /api/push} advertises. */
    static final class PushStatus {
        final String vapidKey;
        final String relayUrl;

        PushStatus(String vapidKey, String relayUrl) {
            this.vapidKey = vapidKey;
            this.relayUrl = relayUrl;
        }
    }

    /**
     * Parses {@code GET /api/push}, returning {@code null} when the JSON is
     * malformed. A missing or invalid {@code relay_url} leaves the relay URL
     * null, so the Space simply has no built-in transport.
     */
    static PushStatus parsePushStatus(String json) {
        if (json == null) return null;
        try {
            Map<String, Object> object = JsonValues.parseObject(json);
            String key = JsonValues.string(object, "key");
            String relayUrl = normalizeRelayUrl(JsonValues.string(object, "relay_url"));
            return new PushStatus(key, relayUrl);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    /** The channel capability created by {@code POST /api/push-relay/channels}. */
    static final class CreatedChannel {
        final String channelId;
        final String pushUrl;
        final String streamToken;

        CreatedChannel(String channelId, String pushUrl, String streamToken) {
            this.channelId = channelId;
            this.pushUrl = pushUrl;
            this.streamToken = streamToken;
        }
    }

    /** Parses the channel-creation answer, or returns null when it is unusable. */
    static CreatedChannel parseCreatedChannel(String json) {
        if (json == null) return null;
        try {
            Map<String, Object> object = JsonValues.parseObject(json);
            String channelId = JsonValues.string(object, "channel_id");
            String pushUrl = normalizeRelayUrl(JsonValues.string(object, "push_url"));
            String streamToken = JsonValues.string(object, "stream_token");
            if (!isValidChannelId(channelId)) return null;
            if (pushUrl == null) return null;
            if (
                streamToken == null
                    || streamToken.isEmpty()
                    || streamToken.length() > MAX_TOKEN_CHARS
            ) {
                return null;
            }
            return new CreatedChannel(channelId, pushUrl, streamToken);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    /** Validates and normalizes an advertised relay base URL, or returns null. */
    static String normalizeRelayUrl(String raw) {
        if (raw == null) return null;
        String value = raw.trim();
        if (value.isEmpty() || value.length() > 512) return null;
        for (int index = 0; index < value.length(); index++) {
            char character = value.charAt(index);
            if (character <= 0x20 || character == 0x7f) return null;
        }
        URI uri;
        try {
            uri = new URI(value);
        } catch (URISyntaxException invalid) {
            return null;
        }
        if (!"https".equalsIgnoreCase(uri.getScheme())) return null;
        if (uri.getHost() == null || uri.getHost().isEmpty()) return null;
        if (uri.getRawUserInfo() != null || uri.getRawQuery() != null || uri.getRawFragment() != null) {
            return null;
        }
        if (uri.getPort() < -1 || uri.getPort() > 65535) return null;
        while (value.endsWith("/")) value = value.substring(0, value.length() - 1);
        return value;
    }

    /**
     * Returns {@code relayUrl} when it is the deployment relay pinned to
     * {@code rootOrigin}, otherwise {@code null}. A Hosted Space keeps its
     * deployment's advertised relay even when a custom relay is configured.
     */
    static String pinnedDeploymentRelayUrl(String relayUrl, String rootOrigin) {
        if (relayUrl == null || rootOrigin == null) return null;
        if (!relayUrl.equals(rootOrigin + Endpoints.Host.PUSH_RELAY)) return null;
        if (!rootOrigin.equals(relayOrigin(relayUrl))) return null;
        return relayUrl;
    }

    /**
     * Normalizes an operator-supplied custom Push Relay base URL.
     *
     * <p>Accepts an HTTPS origin or an HTTPS URL whose path is
     * {@code /api/push-relay} (with optional trailing slash) and returns the
     * base ending in {@code /api/push-relay}; returns {@code null} otherwise.
     */
    static String normalizeCustomRelayUrl(String raw) {
        if (raw == null) return null;
        String trimmed = raw.trim();
        if (trimmed.isEmpty() || trimmed.length() > 512) return null;
        URI uri;
        try {
            uri = new URI(trimmed);
        } catch (URISyntaxException invalid) {
            return null;
        }
        if (!"https".equalsIgnoreCase(uri.getScheme())) return null;
        if (uri.getHost() == null || uri.getHost().isEmpty()) return null;
        if (
            uri.getRawUserInfo() != null
                || uri.getRawQuery() != null
                || uri.getRawFragment() != null
        ) {
            return null;
        }
        if (uri.getPort() < -1 || uri.getPort() > 65535) return null;
        String path = uri.getRawPath();
        if (path == null) path = "";
        while (path.endsWith("/")) path = path.substring(0, path.length() - 1);
        if (!path.isEmpty() && !Endpoints.Host.PUSH_RELAY.equals(path)) return null;
        String host = uri.getHost().toLowerCase(Locale.ROOT);
        int port = uri.getPort();
        if (port == 443) port = -1;
        return (
            "https://"
                + host
                + (port == -1 ? "" : ":" + port)
                + Endpoints.Host.PUSH_RELAY
        );
    }

    /**
     * Validates and trims a custom Push Relay invite token, or returns null.
     *
     * <p>Tokens travel in an HTTP {@code Authorization: Bearer <token>} header,
     * so whitespace, control characters, and non-ASCII bytes are refused.
     */
    static String normalizeCustomRelayToken(String raw) {
        if (raw == null) return null;
        String value = raw.trim();
        if (value.isEmpty() || value.length() > MAX_TOKEN_CHARS) return null;
        for (int index = 0; index < value.length(); index++) {
            char ch = value.charAt(index);
            if (ch < 0x21 || ch > 0x7E) return null;
        }
        return value;
    }

    /** The {@code Origin} header value for a validated relay URL. */
    static String relayOrigin(String relayUrl) {
        String normalized = normalizeRelayUrl(relayUrl);
        if (normalized == null) return null;
        try {
            URI uri = new URI(normalized);
            String host = uri.getHost().toLowerCase(Locale.ROOT);
            int port = uri.getPort();
            return "https://"
                + host
                + (port == -1 || port == 443 ? "" : ":" + port);
        } catch (URISyntaxException invalid) {
            return null;
        }
    }

    static boolean isValidChannelId(String channelId) {
        return channelId != null && CHANNEL_ID.matcher(channelId).matches();
    }

    // --- SSE parsing ---------------------------------------------------------

    /** One decoded Server-Sent Event line group. */
    static final class SseEvent {
        final String id;
        final String event;
        final String data;
        final String comment;

        private SseEvent(String id, String event, String data, String comment) {
            this.id = id;
            this.event = event;
            this.data = data;
            this.comment = comment;
        }

        static SseEvent comment(String text) {
            return new SseEvent(null, null, null, text == null ? "" : text);
        }

        static SseEvent message(String id, String event, String data) {
            return new SseEvent(id, event, data, null);
        }

        boolean isComment() {
            return comment != null;
        }

        boolean isShutdown() {
            return comment != null && "shutdown".equals(comment.trim());
        }

        boolean isMessage() {
            return comment == null && data != null && !data.isEmpty();
        }
    }

    /** Raised when a stream frame exceeds the client's bounded frame size. */
    static final class SseParseException extends Exception {
        SseParseException(String message) {
            super(message);
        }
    }

    /**
     * Incremental UTF-8 Server-Sent Events parser.
     *
     * <p>Bytes may split anywhere: across lines, across a {@code \r\n}, or in
     * the middle of a UTF-8 sequence. A frame (all lines up to the next blank
     * line) is refused once it passes {@link #MAX_SSE_FRAME_BYTES}.
     */
    static final class SseParser {
        private final ByteArrayOutputStream line = new ByteArrayOutputStream();
        private final List<String> dataLines = new ArrayList<>();
        private String eventId;
        private String eventType;
        private int frameBytes;
        private boolean pendingCr;
        private boolean firstLine = true;
        private boolean failed;

        void feed(byte[] chunk, int offset, int length, List<SseEvent> out)
            throws SseParseException {
            if (chunk == null || out == null || failed) return;
            int end = offset + length;
            for (int index = offset; index < end; index++) {
                byte current = chunk[index];
                if (pendingCr) {
                    pendingCr = false;
                    if (current == '\n') continue;
                }
                if (current == '\r' || current == '\n') {
                    if (current == '\r') pendingCr = true;
                    frameBytes++;
                    if (frameBytes > MAX_SSE_FRAME_BYTES) fail();
                    finishLine(out);
                    continue;
                }
                line.write(current);
                frameBytes++;
                if (line.size() > MAX_SSE_LINE_BYTES) fail();
                if (frameBytes > MAX_SSE_FRAME_BYTES) fail();
            }
        }

        void feed(String text, List<SseEvent> out) throws SseParseException {
            if (text == null) return;
            byte[] bytes = text.getBytes(StandardCharsets.UTF_8);
            feed(bytes, 0, bytes.length, out);
        }

        private void fail() throws SseParseException {
            failed = true;
            line.reset();
            dataLines.clear();
            eventType = null;
            throw new SseParseException("SSE frame exceeds the client limit");
        }

        private void finishLine(List<SseEvent> out) {
            String text = new String(line.toByteArray(), StandardCharsets.UTF_8);
            line.reset();
            if (firstLine) {
                firstLine = false;
                if (!text.isEmpty() && text.charAt(0) == '\uFEFF') {
                    text = text.substring(1);
                }
            }
            if (text.isEmpty()) {
                dispatch(out);
                return;
            }
            if (text.charAt(0) == ':') {
                out.add(SseEvent.comment(text.substring(1)));
                return;
            }
            int colon = text.indexOf(':');
            String field = colon < 0 ? text : text.substring(0, colon);
            String value = colon < 0 ? "" : text.substring(colon + 1);
            if (value.startsWith(" ")) value = value.substring(1);
            if ("data".equals(field)) {
                dataLines.add(value);
            } else if ("event".equals(field)) {
                eventType = value;
            } else if ("id".equals(field)) {
                eventId = value.isEmpty() ? null : value;
            }
        }

        private void dispatch(List<SseEvent> out) {
            if (!dataLines.isEmpty()) {
                StringBuilder data = new StringBuilder();
                for (int index = 0; index < dataLines.size(); index++) {
                    if (index > 0) data.append('\n');
                    data.append(dataLines.get(index));
                }
                out.add(SseEvent.message(eventId, eventType, data.toString()));
                dataLines.clear();
                eventType = null;
            }
            frameBytes = 0;
        }
    }

    // --- Relay messages ------------------------------------------------------

    /** One ciphertext message from a stream event or a poll answer. */
    static final class RelayMessage {
        final String id;
        final String channelId;
        final byte[] payload;
        final String encoding;
        final long ttl;
        final long createdAt;
        final long expiresAt;

        RelayMessage(
            String id,
            String channelId,
            byte[] payload,
            String encoding,
            long ttl,
            long createdAt,
            long expiresAt
        ) {
            this.id = id;
            this.channelId = channelId;
            this.payload = payload;
            this.encoding = encoding;
            this.ttl = ttl;
            this.createdAt = createdAt;
            this.expiresAt = expiresAt;
        }
    }

    /** Parses one relay message JSON object, or returns null when unusable. */
    static RelayMessage parseMessage(String json) {
        if (json == null) return null;
        try {
            return parseMessageObject(JsonValues.parseObject(json));
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    private static RelayMessage parseMessageObject(Map<String, Object> object) {
        String id = JsonValues.string(object, "id");
        String channelId = JsonValues.string(object, "channel_id");
        String payload = JsonValues.string(object, "payload");
        String encoding = JsonValues.string(object, "encoding");
        if (id == null || id.isEmpty() || id.length() > MAX_MESSAGE_ID_CHARS) return null;
        if (!isValidChannelId(channelId)) return null;
        if (!ENCODING_AES128GCM.equalsIgnoreCase(encoding)) return null;
        if (payload == null || payload.isEmpty() || payload.length() > MAX_PAYLOAD_BYTES * 2) {
            return null;
        }
        byte[] ciphertext;
        try {
            ciphertext = Base64.getDecoder().decode(payload);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
        if (ciphertext.length == 0 || ciphertext.length > MAX_PAYLOAD_BYTES) return null;
        Long ttl = JsonValues.integer(object, "ttl");
        Long createdAt = JsonValues.integer(object, "created_at");
        Long expiresAt = JsonValues.integer(object, "expires_at");
        return new RelayMessage(
            id,
            channelId,
            ciphertext,
            ENCODING_AES128GCM,
            ttl == null ? 0L : ttl,
            createdAt == null ? 0L : createdAt,
            expiresAt == null ? 0L : expiresAt
        );
    }

    /** Parses a poll answer {@code {"messages":[...]}}; returns null when malformed. */
    static List<RelayMessage> parsePollResponse(String json) {
        if (json == null) return null;
        try {
            Map<String, Object> object = JsonValues.parseObject(json);
            List<Object> messages = JsonValues.array(object, "messages");
            if (messages == null) return null;
            List<RelayMessage> result = new ArrayList<>();
            for (Object item : messages) {
                if (!(item instanceof Map)) continue;
                @SuppressWarnings("unchecked")
                Map<String, Object> entry = (Map<String, Object>) item;
                RelayMessage message = parseMessageObject(entry);
                if (message != null) result.add(message);
            }
            return result;
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    // --- Channel grouping and request bodies ---------------------------------

    /** One Space's relay channel credential and the relay it belongs to. */
    static final class ChannelBinding {
        final String origin;
        final String relayUrl;
        final String channelId;
        final String streamToken;

        ChannelBinding(String origin, String relayUrl, String channelId, String streamToken) {
            this.origin = origin;
            this.relayUrl = relayUrl;
            this.channelId = channelId;
            this.streamToken = streamToken;
        }

        boolean isUsable() {
            return origin != null
                && !origin.isEmpty()
                && normalizeRelayUrl(relayUrl) != null
                && isValidChannelId(channelId)
                && streamToken != null
                && !streamToken.isEmpty()
                && streamToken.length() <= MAX_TOKEN_CHARS;
        }
    }

    /** One stream request: all channels of a relay URL, at most sixteen per request. */
    static final class StreamGroup {
        final String relayUrl;
        final List<ChannelBinding> channels;

        StreamGroup(String relayUrl, List<ChannelBinding> channels) {
            this.relayUrl = relayUrl;
            this.channels = channels;
        }

        ChannelBinding channel(String channelId) {
            for (ChannelBinding binding : channels) {
                if (binding.channelId.equals(channelId)) return binding;
            }
            return null;
        }
    }

    /**
     * Groups channels by relay URL, preserving first-seen order and splitting a
     * relay's channels into groups of at most {@link #MAX_STREAM_CHANNELS}.
     * Unusable or duplicate channel bindings are dropped.
     */
    static List<StreamGroup> streamGroups(List<ChannelBinding> bindings) {
        List<StreamGroup> result = new ArrayList<>();
        if (bindings == null || bindings.isEmpty()) return result;
        Map<String, List<ChannelBinding>> byRelay = new LinkedHashMap<>();
        Set<String> seenChannels = new LinkedHashSet<>();
        for (ChannelBinding binding : bindings) {
            if (binding == null || !binding.isUsable()) continue;
            String relayUrl = normalizeRelayUrl(binding.relayUrl);
            if (!seenChannels.add(relayUrl + "\n" + binding.channelId)) continue;
            List<ChannelBinding> list = byRelay.get(relayUrl);
            if (list == null) {
                list = new ArrayList<>();
                byRelay.put(relayUrl, list);
            }
            list.add(binding);
        }
        for (Map.Entry<String, List<ChannelBinding>> entry : byRelay.entrySet()) {
            List<ChannelBinding> list = entry.getValue();
            for (int start = 0; start < list.size(); start += MAX_STREAM_CHANNELS) {
                int end = Math.min(list.size(), start + MAX_STREAM_CHANNELS);
                result.add(new StreamGroup(entry.getKey(), new ArrayList<>(list.subList(start, end))));
            }
        }
        return result;
    }

    static String buildStreamBody(List<ChannelBinding> channels) {
        return buildChannelBody("channels", channels);
    }

    static String buildPollBody(List<ChannelBinding> channels) {
        return buildChannelBody("channels", channels);
    }

    private static String buildChannelBody(String key, List<ChannelBinding> channels) {
        StringBuilder out = new StringBuilder();
        out.append("{\"").append(key).append("\":[");
        boolean first = true;
        if (channels != null) {
            for (ChannelBinding channel : channels) {
                if (channel == null || !isValidChannelId(channel.channelId)) continue;
                if (channel.streamToken == null || channel.streamToken.isEmpty()) continue;
                if (!first) out.append(',');
                first = false;
                out.append("{\"channel_id\":");
                JsonValues.quote(out, channel.channelId);
                out.append(",\"stream_token\":");
                JsonValues.quote(out, channel.streamToken);
                out.append('}');
            }
        }
        out.append("]}");
        return out.toString();
    }

    static String buildDeleteChannelBody(String streamToken) {
        StringBuilder out = new StringBuilder();
        out.append("{\"stream_token\":");
        JsonValues.quote(out, streamToken == null ? "" : streamToken);
        out.append('}');
        return out.toString();
    }

    // --- Acknowledgement batching --------------------------------------------

    /** One delivered message to acknowledge. */
    static final class Ack {
        final String channelId;
        final String streamToken;
        final String messageId;

        Ack(String channelId, String streamToken, String messageId) {
            this.channelId = channelId;
            this.streamToken = streamToken;
            this.messageId = messageId;
        }
    }

    /**
     * Turns delivered message identifiers into {@code POST /api/push-relay/ack}
     * JSON bodies under the server limits: at most sixteen channels, at most
     * 256 identifiers per channel, and at most 16 KiB per request, with
     * duplicate ids and channels removed.
     */
    static List<String> buildAckBodies(List<Ack> acks) {
        List<String> bodies = new ArrayList<>();
        if (acks == null || acks.isEmpty()) return bodies;
        Map<String, String> tokens = new LinkedHashMap<>();
        Map<String, Set<String>> idsByChannel = new LinkedHashMap<>();
        for (Ack ack : acks) {
            if (ack == null || !isValidChannelId(ack.channelId)) continue;
            if (ack.streamToken == null || ack.streamToken.isEmpty()) continue;
            if (ack.streamToken.length() > MAX_TOKEN_CHARS) continue;
            if (ack.messageId == null || ack.messageId.isEmpty()) continue;
            if (ack.messageId.length() > MAX_MESSAGE_ID_CHARS) continue;
            tokens.putIfAbsent(ack.channelId, ack.streamToken);
            Set<String> ids = idsByChannel.get(ack.channelId);
            if (ids == null) {
                ids = new LinkedHashSet<>();
                idsByChannel.put(ack.channelId, ids);
            }
            ids.add(ack.messageId);
        }
        if (idsByChannel.isEmpty()) return bodies;
        // Outer body wrapper {"channels":[]} is 15 bytes; every single item
        // must fit with it.
        int itemBudget = MAX_ACK_BODY_BYTES - 15;
        List<String> items = new ArrayList<>();
        List<String> itemChannels = new ArrayList<>();
        for (Map.Entry<String, Set<String>> entry : idsByChannel.entrySet()) {
            String channelId = entry.getKey();
            String token = tokens.get(channelId);
            List<String> ids = new ArrayList<>(entry.getValue());
            int position = 0;
            while (position < ids.size()) {
                StringBuilder prefix = new StringBuilder();
                prefix.append("{\"channel_id\":");
                JsonValues.quote(prefix, channelId);
                prefix.append(",\"stream_token\":");
                JsonValues.quote(prefix, token);
                prefix.append(",\"message_ids\":[");
                StringBuilder item = new StringBuilder(prefix);
                int itemBytes =
                    prefix.toString().getBytes(StandardCharsets.UTF_8).length + 2 + 1;
                int start = position;
                while (
                    position < ids.size()
                        && position - start < MAX_ACK_IDS
                ) {
                    String id = ids.get(position);
                    StringBuilder quoted = new StringBuilder();
                    JsonValues.quote(quoted, id);
                    int idBytes = quoted.toString().getBytes(StandardCharsets.UTF_8).length;
                    int extra = (position > start ? 1 : 0) + idBytes;
                    if (itemBytes + extra > itemBudget) break;
                    if (position > start) item.append(',');
                    item.append(quoted);
                    itemBytes += extra;
                    position++;
                }
                if (position == start) {
                    // Unreachable with bounded ids, but never loop forever.
                    position++;
                    continue;
                }
                item.append("]}");
                items.add(item.toString());
                itemChannels.add(channelId);
            }
        }
        StringBuilder current = null;
        int currentBytes = 0;
        int currentChannels = 0;
        Set<String> currentChannelIds = new LinkedHashSet<>();
        for (int index = 0; index < items.size(); index++) {
            String channelId = itemChannels.get(index);
            String item = items.get(index);
            int itemBytes = item.getBytes(StandardCharsets.UTF_8).length;
            boolean mustFlush =
                current != null
                    && (
                        currentChannels >= MAX_STREAM_CHANNELS
                            || currentChannelIds.contains(channelId)
                            || currentBytes + 1 + itemBytes > MAX_ACK_BODY_BYTES
                    );
            if (mustFlush) {
                bodies.add("{\"channels\":[" + current + "]}");
                current = null;
            }
            if (current == null) {
                current = new StringBuilder();
                currentBytes = 15;
                currentChannels = 0;
                currentChannelIds.clear();
            }
            if (currentChannels > 0) {
                current.append(',');
                currentBytes++;
            }
            current.append(item);
            currentBytes += itemBytes;
            currentChannels++;
            currentChannelIds.add(channelId);
        }
        if (current != null) {
            bodies.add("{\"channels\":[" + current + "]}");
        }
        return bodies;
    }

    // --- Multiplexed group auth isolation and message deduplication ----------

    /** Outcome of probing individual channels after a multiplexed 401/403/410. */
    static final class GroupAuthIsolation {
        final boolean relayUnavailable;
        final List<ChannelBinding> failed;
        final List<ChannelBinding> remaining;

        GroupAuthIsolation(
            boolean relayUnavailable,
            List<ChannelBinding> failed,
            List<ChannelBinding> remaining
        ) {
            this.relayUnavailable = relayUnavailable;
            this.failed = failed;
            this.remaining = remaining;
        }
    }

    /** Probe function returning the HTTP status for one channel, or -1 on transport failure. */
    interface ChannelProbe {
        int probe(ChannelBinding binding);
    }

    /**
     * Isolates invalid channels inside a multiplexed group after a 401/403/410.
     *
     * <p>A single-channel group needs no probing. A multi-channel group probes
     * each binding individually: a 404 marks the whole relay unavailable;
     * 401/403/410 isolates only the rejected channels; transient failures
     * (-1, 429, 5xx) leave the channel in the healthy set so a network blip
     * never revokes a valid channel.
     */
    static GroupAuthIsolation isolateGroupAuthError(
        StreamGroup group,
        ChannelProbe probe
    ) {
        if (group == null || group.channels == null || group.channels.isEmpty()) {
            return new GroupAuthIsolation(
                false,
                Collections.<ChannelBinding>emptyList(),
                Collections.<ChannelBinding>emptyList()
            );
        }
        if (group.channels.size() <= 1) {
            return new GroupAuthIsolation(
                false,
                new ArrayList<>(group.channels),
                Collections.<ChannelBinding>emptyList()
            );
        }
        List<ChannelBinding> failed = new ArrayList<>();
        List<ChannelBinding> remaining = new ArrayList<>();
        for (ChannelBinding binding : group.channels) {
            int status = probe.probe(binding);
            if (status == 404) {
                return new GroupAuthIsolation(
                    true,
                    new ArrayList<>(group.channels),
                    Collections.<ChannelBinding>emptyList()
                );
            }
            if (status == 401 || status == 403 || status == 410) {
                failed.add(binding);
            } else {
                remaining.add(binding);
            }
        }
        return new GroupAuthIsolation(false, failed, remaining);
    }

    /**
     * Bounded LRU set of recently delivered {@code (channelId, messageId)}
     * pairs, preventing duplicate local notifications when SSE and periodic
     * WorkManager polling overlap or when an acknowledgement is retried.
     */
    static final class RecentMessageIds {
        private final int capacity;
        private final LinkedHashMap<String, Boolean> entries;

        RecentMessageIds(int capacity) {
            if (capacity <= 0) {
                throw new IllegalArgumentException("capacity must be positive");
            }
            this.capacity = capacity;
            this.entries = new LinkedHashMap<String, Boolean>(capacity, 0.75f, true) {
                @Override
                protected boolean removeEldestEntry(Map.Entry<String, Boolean> eldest) {
                    return size() > RecentMessageIds.this.capacity;
                }
            };
        }

        /**
         * Marks {@code (channelId, messageId)} as seen; returns {@code true} if
         * it was not already present and {@code false} if it is a recent
         * duplicate.
         */
        synchronized boolean markIfNew(String channelId, String messageId) {
            if (channelId == null || messageId == null) return true;
            String key = channelId + "\0" + messageId;
            if (entries.get(key) != null) return false;
            entries.put(key, Boolean.TRUE);
            return true;
        }
    }
}
