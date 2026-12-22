package ai.neha.android;

import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Base64;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.regex.Pattern;

/**
 * One direct Space's stable address, as the Space's pairing answer names it.
 *
 * <p>The fields mirror the Rust {@code DirectTarget} the native library dials,
 * so {@link #toJson()} is the {@code target_json} {@code start_bridge} takes.
 * Nothing here is secret except {@link #relayToken()}, which never reaches a
 * {@link #toString()} or a log line. The Space's endpoint id also yields its
 * canonical peer origin, {@code https://<slug16>.p2p.neha.invalid}, the stable
 * identity the shell saves a direct Space under across bridge restarts.
 */
final class DirectTarget {

    static final String PEER_SUFFIX = ".p2p.neha.invalid";
    private static final String SLUG_DOMAIN = "neha-p2p-v1";
    private static final String BASE32_LOWER = "abcdefghijklmnopqrstuvwxyz234567";
    private static final Pattern ENDPOINT = Pattern.compile("^[A-Za-z0-9_-]{43}$");
    private static final Pattern HINT = Pattern.compile("^\\[?[0-9A-Fa-f:.]+]?:[0-9]{1,5}$");
    private static final Pattern CA_PIN = Pattern.compile("^[0-9A-Fa-f]{64}$");
    private static final Pattern COOKIE_NAME = Pattern.compile("^[A-Za-z0-9_-]{1,128}$");
    private static final Pattern RELAY_TOKEN = Pattern.compile("^[!-~]{1,8192}$");
    private static final Pattern RELAY_URL = Pattern.compile("^https://[^\\s\\p{Cntrl}]{4,2048}$");
    private static final Pattern TEXT = Pattern.compile("^[^\\p{Cntrl}]{1,512}$");
    private static final Base64.Decoder BASE64 = Base64.getUrlDecoder();

    private final String endpointId;
    private final List<String> hints;
    private final String relayUrl;
    private final String caSha256;
    private final Long qadPort;
    private final String relayToken;
    private final String cookieName;
    private final String spaceId;
    private final String spaceAddress;
    private final String spaceName;

    private DirectTarget(
        String endpointId,
        List<String> hints,
        String relayUrl,
        String caSha256,
        Long qadPort,
        String relayToken,
        String cookieName,
        String spaceId,
        String spaceAddress,
        String spaceName
    ) {
        this.endpointId = endpointId;
        this.hints = Collections.unmodifiableList(new ArrayList<>(hints));
        this.relayUrl = relayUrl;
        this.caSha256 = caSha256;
        this.qadPort = qadPort;
        this.relayToken = relayToken;
        this.cookieName = cookieName;
        this.spaceId = spaceId;
        this.spaceAddress = spaceAddress;
        this.spaceName = spaceName;
    }

    String endpointId() {
        return endpointId;
    }

    List<String> hints() {
        return hints;
    }

    String relayUrl() {
        return relayUrl;
    }

    String caSha256() {
        return caSha256;
    }

    /** The relay's QUIC address discovery port, or null for a pure LAN Space. */
    Long qadPort() {
        return qadPort;
    }

    /** A bearer token for the self-hosted relay, or null. Never log this. */
    String relayToken() {
        return relayToken;
    }

    /** The same target with {@code token} as its relay grant. */
    DirectTarget withRelayToken(String token) {
        return new DirectTarget(
            endpointId,
            hints,
            relayUrl,
            caSha256,
            qadPort,
            token,
            cookieName,
            spaceId,
            spaceAddress,
            spaceName
        );
    }

    String cookieName() {
        return cookieName;
    }

    String spaceId() {
        return spaceId;
    }

    String spaceAddress() {
        return spaceAddress;
    }

    String spaceName() {
        return spaceName;
    }

    /** The 16-character base32 label the Space's endpoint id derives. */
    String slug() {
        return slug16(endpointId);
    }

    /** The canonical origin the saved direct Space is known under. */
    String peerOrigin() {
        return "https://" + slug() + PEER_SUFFIX;
    }

    /** The JSON {@code start_bridge} takes as {@code target_json}. */
    String toJson() {
        StringBuilder json = new StringBuilder(256);
        json.append("{\"endpoint_id\":");
        JsonValues.quote(json, endpointId);
        json.append(",\"hints\":[");
        for (int index = 0; index < hints.size(); index++) {
            if (index > 0) json.append(',');
            JsonValues.quote(json, hints.get(index));
        }
        json.append(']');
        optional(json, "relay_url", relayUrl);
        optional(json, "ca_sha256", caSha256);
        if (qadPort != null) json.append(",\"qad_port\":").append(qadPort);
        optional(json, "relay_token", relayToken);
        optional(json, "cookie_name", cookieName);
        optional(json, "space_id", spaceId);
        optional(json, "space_address", spaceAddress);
        optional(json, "space_name", spaceName);
        return json.append('}').toString();
    }

    /**
     * Reads one target from the pairing answer or the saved record. A missing
     * endpoint id, an id that is not 32 bytes, or a field outside its shape
     * refuses the whole target rather than trusting part of it.
     */
    static DirectTarget fromJson(String json) {
        return parse(JsonValues.parseObject(json));
    }

    static DirectTarget parse(Map<String, Object> object) {
        if (object == null) throw new IllegalArgumentException("The direct target is invalid.");
        String endpoint = JsonValues.string(object, "endpoint_id");
        if (endpoint == null || !ENDPOINT.matcher(endpoint).matches()) {
            throw new IllegalArgumentException("The direct target is invalid.");
        }
        try {
            if (BASE64.decode(endpoint).length != 32) throw new IllegalArgumentException("The direct target is invalid.");
        } catch (IllegalArgumentException notBase64) {
            throw new IllegalArgumentException("The direct target is invalid.");
        }
        List<String> hints = new ArrayList<>();
        List<Object> rawHints = JsonValues.array(object, "hints");
        if (rawHints != null) {
            if (rawHints.size() > 64) throw new IllegalArgumentException("The direct target is invalid.");
            for (Object hint : rawHints) {
                if (!(hint instanceof String) || !HINT.matcher((String) hint).matches()) {
                    throw new IllegalArgumentException("The direct target is invalid.");
                }
                hints.add((String) hint);
            }
        }
        String relayUrl = text(object, "relay_url", RELAY_URL);
        String ca = strictString(object, "ca_sha256");
        if (ca != null) {
            if (!CA_PIN.matcher(ca).matches()) throw new IllegalArgumentException("The direct target is invalid.");
            ca = ca.toLowerCase(java.util.Locale.ROOT);
        }
        Object rawPort = object.get("qad_port");
        if (rawPort != null && !(rawPort instanceof Long) && !(rawPort instanceof Double)) {
            throw new IllegalArgumentException("The direct target is invalid.");
        }
        Long qadPort = JsonValues.integer(object, "qad_port");
        if (rawPort != null && qadPort == null) throw new IllegalArgumentException("The direct target is invalid.");
        if (qadPort != null && (qadPort < 1 || qadPort > 65535)) {
            throw new IllegalArgumentException("The direct target is invalid.");
        }
        return new DirectTarget(
            endpoint,
            hints,
            relayUrl,
            ca,
            qadPort,
            text(object, "relay_token", RELAY_TOKEN),
            text(object, "cookie_name", COOKIE_NAME),
            text(object, "space_id", TEXT),
            text(object, "space_address", TEXT),
            text(object, "space_name", TEXT)
        );
    }

    /**
     * {@code base32_lower(SHA-256("neha-p2p-v1" || public_key)[..10])}, the
     * same label the Space derives from its endpoint id, so both sides name
     * the bridge host and the peer origin identically.
     */
    static String slug16(String endpointId) {
        byte[] publicKey = BASE64.decode(endpointId);
        MessageDigest sha256;
        try {
            sha256 = MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException unavailable) {
            throw new IllegalStateException("SHA-256 is unavailable", unavailable);
        }
        sha256.update(SLUG_DOMAIN.getBytes(java.nio.charset.StandardCharsets.US_ASCII));
        byte[] digest = sha256.digest(publicKey);
        StringBuilder out = new StringBuilder(16);
        int buffer = 0;
        int bits = 0;
        for (int index = 0; index < 10; index++) {
            buffer = (buffer << 8) | (digest[index] & 0xff);
            bits += 8;
            while (bits >= 5) {
                bits -= 5;
                out.append(BASE32_LOWER.charAt((buffer >> bits) & 0x1f));
            }
        }
        if (bits > 0) out.append(BASE32_LOWER.charAt((buffer << (5 - bits)) & 0x1f));
        return out.toString();
    }

    @Override
    public String toString() {
        return "DirectTarget{endpoint_id=" + endpointId + ", hints=" + hints.size() + ", relay_url="
            + relayUrl + ", qad_port=" + qadPort + ", cookie_name=" + cookieName + ", space_id="
            + spaceId + ", space_name=" + spaceName + ", relay_token="
            + (relayToken == null ? null : "<redacted>") + "}";
    }

    /** The field's String, or null; a present non-String value is refused. */
    private static String strictString(Map<String, Object> object, String key) {
        Object value = object.get(key);
        if (value == null) return null;
        if (!(value instanceof String)) throw new IllegalArgumentException("The direct target is invalid.");
        return (String) value;
    }

    private static String text(Map<String, Object> object, String key, Pattern shape) {
        String value = strictString(object, key);
        if (value != null && !shape.matcher(value).matches()) {
            throw new IllegalArgumentException("The direct target is invalid.");
        }
        return value;
    }

    private static void optional(StringBuilder json, String key, String value) {
        if (value == null) return;
        json.append(",\"").append(key).append("\":");
        JsonValues.quote(json, value);
    }
}
