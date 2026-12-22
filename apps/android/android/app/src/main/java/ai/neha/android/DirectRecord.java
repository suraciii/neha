package ai.neha.android;

import java.util.Map;

/**
 * What this device keeps for one paired direct Space between launches.
 *
 * <p>The session token the pairing answer carried becomes the Space's Host
 * Session cookie on the bridge origin, and the target is what
 * {@code start_bridge} dials. The record lives in the app's private storage
 * beside the saved Space list, never in that list's JSON, and never in a log
 * line. A Space that does not sign the device in has neither a token nor a
 * cookie name.
 */
final class DirectRecord {

    private final String token;
    private final String cookieName;
    private final DirectTarget target;

    DirectRecord(String token, String cookieName, DirectTarget target) {
        if (target == null) throw new IllegalArgumentException("The direct record is invalid.");
        boolean hasToken = token != null;
        boolean hasName = cookieName != null;
        if (hasToken != hasName) throw new IllegalArgumentException("The direct record is invalid.");
        if (hasToken && !BridgeGate.isSessionCookie(sessionHeader(token, cookieName))) {
            throw new IllegalArgumentException("The direct record is invalid.");
        }
        this.token = token;
        this.cookieName = cookieName;
        this.target = target;
    }

    /** The paired session token, or null. Never log this. */
    String token() {
        return token;
    }

    String cookieName() {
        return cookieName;
    }

    DirectTarget target() {
        return target;
    }

    /** The same session with {@code target} as the Space it dials. */
    DirectRecord withTarget(DirectTarget target) {
        return new DirectRecord(token, cookieName, target);
    }

    /** The canonical origin this record's Space is saved under. */
    String peerOrigin() {
        return target.peerOrigin();
    }

    /** {@code <cookie_name>=<token>} for a request header, or null. */
    String sessionCookieHeader() {
        return token == null ? null : sessionHeader(token, cookieName);
    }

    String toJson() {
        StringBuilder json = new StringBuilder(128);
        json.append("{\"token\":");
        if (token == null) {
            json.append("null");
        } else {
            JsonValues.quote(json, token);
        }
        json.append(",\"cookie_name\":");
        if (cookieName == null) {
            json.append("null");
        } else {
            JsonValues.quote(json, cookieName);
        }
        json.append(",\"target\":").append(target.toJson()).append('}');
        return json.toString();
    }

    static DirectRecord fromJson(String json) {
        Map<String, Object> object = JsonValues.parseObject(json);
        Map<String, Object> rawTarget = JsonValues.object(object, "target");
        if (rawTarget == null) throw new IllegalArgumentException("The direct record is invalid.");
        return new DirectRecord(
            JsonValues.string(object, "token"),
            JsonValues.string(object, "cookie_name"),
            DirectTarget.parse(rawTarget)
        );
    }

    @Override
    public String toString() {
        return "DirectRecord{peer_origin=" + peerOrigin() + ", cookie_name=" + cookieName
            + ", token=" + (token == null ? null : "<redacted>") + ", target=" + target + "}";
    }

    private static String sessionHeader(String token, String name) {
        return name + "=" + token;
    }
}
