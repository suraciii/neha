package ai.neha.android;

import java.nio.charset.StandardCharsets;
import java.util.Base64;
import java.util.regex.Pattern;

/**
 * The direct connect code a Space hands to a phone.
 *
 * <p>Two inputs carry one: the whole text is a {@code neha-connect/1:} code, or
 * a link's {@code #p2p=} fragment holds it, percent-encoded, as in
 * {@code https://space.example.com/connect?pair=<nonce>#p2p=<code>}. The
 * fragment never reaches a server, so a browser opens the link as the web
 * connect page while Neha pairs over the direct connection instead. The rules
 * mirror the desktop shell's {@code extractConnectCode}: the link part of a
 * mixed link must still be a Space address, and a code is only recognized by
 * its shape. The native library decodes and verifies it; this class never
 * learns the Space it names.
 */
final class ConnectCode {

    static final String PREFIX = "neha-connect/1:";
    static final int MAX_INPUT_LENGTH = 16 * 1024;
    /** {@code ver | flags | space_pk | token | expires_at | hints_count}. */
    static final int MIN_PAYLOAD_BYTES = 1 + 1 + 32 + 32 + 8 + 1;
    /** Flag bit 0 pairs a Remote Local Computer instead of a phone. */
    private static final int FLAG_COMPUTER_PAIR = 1 << 0;

    private static final Pattern CODE = Pattern.compile("^neha-connect/1:[A-Za-z0-9_-]+$");
    private static final Base64.Decoder BASE64 = Base64.getUrlDecoder();

    private ConnectCode() {}

    /** The connect code {@code input} carries, or null when it carries none. */
    static String extract(String input) {
        if (input == null) return null;
        String text = input.trim();
        if (text.isEmpty() || text.length() > MAX_INPUT_LENGTH) return null;
        if (CODE.matcher(text).matches()) return isPlausible(text) ? text : null;
        String fragment = mixedLinkFragment(text);
        if (fragment == null) return null;
        for (String part : fragment.split("&", -1)) {
            if (!part.startsWith("p2p=")) continue;
            String candidate = percentDecode(part.substring(4)).trim();
            if (CODE.matcher(candidate).matches() && isPlausible(candidate)) return candidate;
        }
        return null;
    }

    /**
     * Whether {@code input} presents itself as a mixed link: its fragment holds
     * a {@code p2p=} part. Such an input is refused when it carries no usable
     * code instead of being opened as an ordinary web page, so a damaged code
     * never silently degrades to the web connection.
     */
    static boolean isMixedLink(String input) {
        String fragment = mixedLinkFragment(input);
        if (fragment == null) return false;
        for (String part : fragment.split("&", -1)) {
            if (part.startsWith("p2p=")) return true;
        }
        return false;
    }

    /** Whether a well-formed code pairs a computer rather than this phone. */
    static boolean isComputerPair(String code) {
        byte[] payload = decode(code);
        if (payload == null || payload.length < MIN_PAYLOAD_BYTES || payload[0] != 1) return false;
        return (payload[1] & FLAG_COMPUTER_PAIR) != 0;
    }

    /**
     * The fragment of a link whose part before the {@code #} is a Space
     * address, or null for anything else. An ordinary HTTPS address, an
     * invitation, and a loopback development address all pass unchanged.
     */
    private static String mixedLinkFragment(String text) {
        if (text.indexOf('#') < 0) return null;
        String page;
        try {
            page = SpaceAddress.parse(text).page();
        } catch (IllegalArgumentException notAnAddress) {
            return null;
        }
        int hash = page.indexOf('#');
        return hash < 0 ? null : page.substring(hash + 1);
    }

    /** Whether the payload decodes to a version-1 code with its fixed fields. */
    private static boolean isPlausible(String code) {
        byte[] payload = decode(code);
        return payload != null && payload.length >= MIN_PAYLOAD_BYTES && payload[0] == 1;
    }

    private static byte[] decode(String code) {
        if (code == null || !code.startsWith(PREFIX)) return null;
        try {
            return BASE64.decode(code.substring(PREFIX.length()));
        } catch (IllegalArgumentException notBase64) {
            return null;
        }
    }

    /** Percent-decodes a fragment value; a stray {@code %} passes through. */
    private static String percentDecode(String value) {
        byte[] bytes = value.getBytes(StandardCharsets.UTF_8);
        StringBuilder out = new StringBuilder(bytes.length);
        for (int index = 0; index < bytes.length; index++) {
            int current = bytes[index] & 0xff;
            if (current == '%' && index + 2 < bytes.length) {
                int high = hexDigit(bytes[index + 1]);
                int low = hexDigit(bytes[index + 2]);
                if (high >= 0 && low >= 0) {
                    out.append((char) ((high << 4) | low));
                    index += 2;
                    continue;
                }
            }
            out.append((char) current);
        }
        return out.toString();
    }

    private static int hexDigit(byte value) {
        if (value >= '0' && value <= '9') return value - '0';
        if (value >= 'a' && value <= 'f') return value - 'a' + 10;
        if (value >= 'A' && value <= 'F') return value - 'A' + 10;
        return -1;
    }
}
