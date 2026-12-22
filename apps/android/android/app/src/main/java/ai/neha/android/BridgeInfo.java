package ai.neha.android;

import java.util.Map;

/**
 * One running local bridge, as {@code start_bridge} describes it.
 *
 * <p>The three fields are checked against the bridge contract before the shell
 * acts on any of them: the loopback origin is exactly
 * {@code http://neha-peer-<slug16>.localhost:<port>}, the canonical peer origin
 * is {@code https://<the same slug16>.p2p.neha.invalid}, and the gate cookie is
 * the 256-bit capability. A descriptor that names two different Spaces is
 * refused whole. The gate never reaches {@link #toString()}.
 */
final class BridgeInfo {

    private final String url;
    private final String peerOrigin;
    private final String gateCookieHeader;

    private BridgeInfo(String url, String peerOrigin, String gateCookieHeader) {
        this.url = url;
        this.peerOrigin = peerOrigin;
        this.gateCookieHeader = gateCookieHeader;
    }

    /** The loopback origin the Space WebView loads. */
    String url() {
        return url;
    }

    /** The canonical origin the bridge stands for. */
    String peerOrigin() {
        return peerOrigin;
    }

    String slug() {
        return BridgeGate.slugOf(url);
    }

    int port() {
        return BridgeGate.portOf(url);
    }

    /** The exact {@code Host} header the bridge answers to. */
    String host() {
        return BridgeGate.hostOf(url);
    }

    /** {@code _neha_bridge_gate=<secret>}; never hand this to a page. */
    String gateCookieHeader() {
        return gateCookieHeader;
    }

    /** Reads the {@code start_bridge} answer; a malformed one is refused. */
    static BridgeInfo parse(String json) {
        Map<String, Object> object = JsonValues.parseObject(json);
        Object url = object.get("url");
        Object peerOrigin = object.get("peer_origin");
        Object gate = object.get("gate_cookie");
        if (!(url instanceof String) || !(peerOrigin instanceof String) || !(gate instanceof String)) {
            throw new IllegalArgumentException("The bridge descriptor is invalid.");
        }
        return of((String) url, (String) gate, (String) peerOrigin);
    }

    static BridgeInfo of(String url, String gateCookieHeader, String peerOrigin) {
        String gate = BridgeGate.normalizeGateHeader(gateCookieHeader);
        if (!BridgeGate.isBridgeOrigin(url)
            || gate == null
            || !BridgeGate.peerOriginOf(url).equals(peerOrigin)) {
            throw new IllegalArgumentException("The bridge descriptor is invalid.");
        }
        return new BridgeInfo(url, peerOrigin, gate);
    }

    @Override
    public String toString() {
        return "BridgeInfo{url=" + url + ", peer_origin=" + peerOrigin + ", gate_cookie=<redacted>}";
    }
}
