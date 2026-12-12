package ai.neha.android;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * The Spaces saved on this device, in the order they were added.
 *
 * <p>This class is plain Java: the list, its active origin, migration, and
 * serialization are unit-tested without Android or an HTTP stack. A hostname is
 * the saved Space's identity because Android's CookieManager shares cookies
 * across ports and schemes. The full origin is retained for navigation; an
 * invitation page is opened once and never saved.
 */
final class SpaceList {

    static final int MAX_SPACES = 20;
    static final String HOSTNAME_CONFLICT =
        "A Space with that hostname is already saved at a different address. Remove it before adding another.";

    private final List<String> origins = new ArrayList<>();
    private final Map<String, SpaceBootstrap> metadata = new HashMap<>();
    private String active;

    static SpaceList fromLegacy(String origin) {
        SpaceList list = new SpaceList();
        if (origin != null && !origin.trim().isEmpty()) {
            try {
                list.add(origin);
            } catch (IllegalArgumentException ignored) {
                // A damaged legacy value must not keep the app on its address
                // screen forever. The User can enter a valid Space again.
            }
        }
        return list;
    }

    static SpaceList fromJson(String value) {
        if (value == null || value.trim().isEmpty()) return new SpaceList();
        Json json = new Json(value);
        json.expect('{');
        List<String> saved = new ArrayList<>();
        String savedActive = null;
        Map<String, String[]> savedMetadata = new LinkedHashMap<>();
        json.whitespace();
        if (!json.consume('}')) {
            do {
                String key = json.string();
                json.expect(':');
                if ("origins".equals(key)) {
                    saved.addAll(json.stringArray());
                } else if ("active".equals(key)) {
                    savedActive = json.nullableString();
                } else if ("metadata".equals(key)) {
                    json.metadataMap(savedMetadata);
                } else {
                    throw json.invalid();
                }
            } while (json.consume(','));
            json.expect('}');
        }
        json.finish();

        SpaceList list = new SpaceList();
        for (String origin : saved) {
            try {
                list.add(origin);
            } catch (IllegalArgumentException ignored) {
                // Ignore a damaged entry rather than losing every valid Space.
            }
        }
        for (Map.Entry<String, String[]> entry : savedMetadata.entrySet()) {
            try {
                String origin = normalize(entry.getKey());
                if (!list.origins.contains(origin)) continue;
                String[] fields = entry.getValue();
                SpaceBootstrap info = SpaceBootstrap.of(origin, fields[0], fields[1]);
                if (info != null) list.metadata.put(origin, info);
            } catch (IllegalArgumentException ignored) {
                // Ignore damaged or invalid metadata rather than losing the Space.
            }
        }
        list.active = null;
        if (savedActive != null) {
            try {
                String origin = normalize(savedActive);
                if (list.origins.contains(origin)) list.active = origin;
            } catch (IllegalArgumentException ignored) {
                // An active origin that is not saved is not a usable selection.
            }
        }
        return list;
    }

    /** Adds an exact origin. A different origin on the same hostname is refused. */
    boolean add(String address) {
        String origin = normalize(address);
        int index = indexOfHost(origin);
        if (index >= 0) {
            if (!origins.get(index).equals(origin)) throw new IllegalArgumentException(HOSTNAME_CONFLICT);
        } else {
            if (origins.size() >= MAX_SPACES) return false;
            origins.add(origin);
        }
        active = origin;
        return true;
    }

    /** Selects only an exact normalized origin already present in the list. */
    boolean switchTo(String address) {
        String origin = normalize(address);
        if (!origins.contains(origin)) return false;
        active = origin;
        return true;
    }

    /** Forgets only an exact saved origin. Forgetting the active origin clears it. */
    boolean forget(String address) {
        String origin = normalize(address);
        if (!origins.remove(origin)) return false;
        metadata.remove(origin);
        if (origin.equals(active)) active = null;
        return true;
    }

    /**
     * Replaces the loopback origin with the canonical local host after its one
     * accepted redirect, without disturbing the list's order or another active
     * Space.
     */
    boolean replace(String previous, String next) {
        String from = normalize(previous);
        String to = normalize(next);
        int index = origins.indexOf(from);
        if (index < 0) return false;
        String current = origins.get(index);
        if (current.equals(to)) return true;

        boolean wasActive = current.equals(active);
        int targetIndex = origins.indexOf(to);
        if (targetIndex >= 0) {
            origins.remove(index);
            SpaceBootstrap previousMetadata = metadata.remove(from);
            if (previousMetadata != null && !metadata.containsKey(to)) {
                SpaceBootstrap migrated = SpaceBootstrap.of(
                    to,
                    previousMetadata.addressMode(),
                    previousMetadata.rootOrigin()
                );
                if (migrated != null) metadata.put(to, migrated);
            }
            if (wasActive) active = to;
            return true;
        }
        if (indexOfHost(to) >= 0) return false;
        origins.set(index, to);
        SpaceBootstrap previousMetadata = metadata.remove(from);
        if (previousMetadata != null) {
            SpaceBootstrap migrated = SpaceBootstrap.of(
                to,
                previousMetadata.addressMode(),
                previousMetadata.rootOrigin()
            );
            if (migrated != null) metadata.put(to, migrated);
        }
        if (wasActive) active = to;
        return true;
    }

    List<String> origins() {
        return Collections.unmodifiableList(new ArrayList<>(origins));
    }

    boolean contains(String address) {
        return origins.contains(normalize(address));
    }

    boolean hasHostnameConflict(String address) {
        String origin = normalize(address);
        int index = indexOfHost(origin);
        return index >= 0 && !origins.get(index).equals(origin);
    }

    String savedOrigin(String address) {
        String origin = normalize(address);
        return origins.contains(origin) ? origin : null;
    }

    String activeOrigin() {
        return active;
    }

    SpaceBootstrap bootstrapOf(String address) {
        if (address == null) return null;
        String origin;
        try {
            origin = normalize(address);
        } catch (IllegalArgumentException ignored) {
            return null;
        }
        return metadata.get(origin);
    }

    String addressModeOf(String address) {
        SpaceBootstrap info = bootstrapOf(address);
        return info == null ? null : info.addressMode();
    }

    String rootOriginOf(String address) {
        SpaceBootstrap info = bootstrapOf(address);
        return info == null ? null : info.rootOrigin();
    }

    boolean setBootstrap(String address, SpaceBootstrap bootstrap) {
        String origin = normalize(address);
        if (!origins.contains(origin)) return false;
        if (bootstrap == null) {
            metadata.remove(origin);
            return true;
        }
        SpaceBootstrap validated = SpaceBootstrap.of(
            origin,
            bootstrap.addressMode(),
            bootstrap.rootOrigin()
        );
        if (validated == null) return false;
        metadata.put(origin, validated);
        return true;
    }

    boolean setMetadata(String address, String addressMode, String rootOrigin) {
        String origin = normalize(address);
        if (!origins.contains(origin)) return false;
        if (addressMode == null && rootOrigin == null) {
            metadata.remove(origin);
            return true;
        }
        SpaceBootstrap validated = SpaceBootstrap.of(origin, addressMode, rootOrigin);
        if (validated == null) return false;
        metadata.put(origin, validated);
        return true;
    }

    String toJson() {
        StringBuilder json = new StringBuilder();
        json.append("{\"origins\":[");
        for (int index = 0; index < origins.size(); index++) {
            if (index > 0) json.append(',');
            quote(json, origins.get(index));
        }
        json.append("],\"active\":");
        if (active == null) {
            json.append("null");
        } else {
            quote(json, active);
        }
        if (!metadata.isEmpty()) {
            json.append(",\"metadata\":{");
            boolean first = true;
            for (String origin : origins) {
                SpaceBootstrap info = metadata.get(origin);
                if (info == null) continue;
                if (!first) json.append(',');
                first = false;
                quote(json, origin);
                json.append(":{\"address_mode\":");
                quote(json, info.addressMode());
                json.append(",\"root_origin\":");
                if (info.rootOrigin() == null) {
                    json.append("null");
                } else {
                    quote(json, info.rootOrigin());
                }
                json.append('}');
            }
            json.append('}');
        }
        return json.append('}').toString();
    }

    private static String normalize(String address) {
        return SpaceAddress.parse(address).origin();
    }

    private int indexOfHost(String origin) {
        String host = SpaceAddress.hostnameOf(origin);
        if (host == null) return -1;
        for (int index = 0; index < origins.size(); index++) {
            if (host.equals(SpaceAddress.hostnameOf(origins.get(index)))) return index;
        }
        return -1;
    }

    private static void quote(StringBuilder output, String value) {
        output.append('"');
        for (int index = 0; index < value.length(); index++) {
            char character = value.charAt(index);
            switch (character) {
                case '"':
                    output.append("\\\"");
                    break;
                case '\\':
                    output.append("\\\\");
                    break;
                case '\b':
                    output.append("\\b");
                    break;
                case '\f':
                    output.append("\\f");
                    break;
                case '\n':
                    output.append("\\n");
                    break;
                case '\r':
                    output.append("\\r");
                    break;
                case '\t':
                    output.append("\\t");
                    break;
                default:
                    if (character < 0x20) {
                        output.append("\\u");
                        String hex = Integer.toHexString(character);
                        for (int padding = hex.length(); padding < 4; padding++) output.append('0');
                        output.append(hex);
                    } else {
                        output.append(character);
                    }
                    break;
            }
        }
        output.append('"');
    }

    /** A small parser for the JSON shape this class writes; no org.json needed. */
    private static final class Json {
        private final String source;
        private int offset;

        Json(String source) {
            this.source = source;
        }

        void expect(char expected) {
            whitespace();
            if (offset >= source.length() || source.charAt(offset) != expected) throw invalid();
            offset++;
        }

        boolean consume(char expected) {
            whitespace();
            if (offset < source.length() && source.charAt(offset) == expected) {
                offset++;
                return true;
            }
            return false;
        }

        void whitespace() {
            while (offset < source.length()) {
                char character = source.charAt(offset);
                if (character != ' ' && character != '\n' && character != '\r' && character != '\t') break;
                offset++;
            }
        }

        String string() {
            expect('"');
            StringBuilder value = new StringBuilder();
            while (offset < source.length()) {
                char character = source.charAt(offset++);
                if (character == '"') return value.toString();
                if (character < 0x20) throw invalid();
                if (character != '\\') {
                    value.append(character);
                    continue;
                }
                if (offset >= source.length()) throw invalid();
                char escaped = source.charAt(offset++);
                switch (escaped) {
                    case '"':
                        value.append('"');
                        break;
                    case '\\':
                        value.append('\\');
                        break;
                    case '/':
                        value.append('/');
                        break;
                    case 'b':
                        value.append('\b');
                        break;
                    case 'f':
                        value.append('\f');
                        break;
                    case 'n':
                        value.append('\n');
                        break;
                    case 'r':
                        value.append('\r');
                        break;
                    case 't':
                        value.append('\t');
                        break;
                    case 'u':
                        if (offset + 4 > source.length()) throw invalid();
                        String hex = source.substring(offset, offset + 4);
                        try {
                            value.append((char) Integer.parseInt(hex, 16));
                        } catch (NumberFormatException ex) {
                            throw invalid();
                        }
                        offset += 4;
                        break;
                    default:
                        throw invalid();
                }
            }
            throw invalid();
        }

        List<String> stringArray() {
            expect('[');
            List<String> values = new ArrayList<>();
            whitespace();
            if (consume(']')) return values;
            do {
                values.add(string());
            } while (consume(','));
            expect(']');
            return values;
        }

        String nullableString() {
            whitespace();
            if (offset + 4 <= source.length() && source.startsWith("null", offset)) {
                offset += 4;
                return null;
            }
            return string();
        }

        void metadataMap(Map<String, String[]> target) {
            whitespace();
            if (offset + 4 <= source.length() && source.startsWith("null", offset)) {
                offset += 4;
                return;
            }
            expect('{');
            whitespace();
            if (consume('}')) return;
            do {
                String origin = string();
                expect(':');
                String[] fields = metadataEntry();
                if (fields != null) target.put(origin, fields);
            } while (consume(','));
            expect('}');
        }

        private String[] metadataEntry() {
            whitespace();
            if (offset + 4 <= source.length() && source.startsWith("null", offset)) {
                offset += 4;
                return null;
            }
            expect('{');
            String addressMode = null;
            String rootOrigin = null;
            whitespace();
            if (!consume('}')) {
                do {
                    String key = string();
                    expect(':');
                    if ("address_mode".equals(key)) {
                        addressMode = nullableString();
                    } else if ("root_origin".equals(key)) {
                        rootOrigin = nullableString();
                    } else {
                        skipValue(0);
                    }
                } while (consume(','));
                expect('}');
            }
            return new String[] { addressMode, rootOrigin };
        }

        private void skipValue(int depth) {
            if (depth > 16) throw invalid();
            whitespace();
            if (offset >= source.length()) throw invalid();
            char current = source.charAt(offset);
            if (current == '"') {
                string();
            } else if (current == '{') {
                offset++;
                whitespace();
                if (!consume('}')) {
                    do {
                        string();
                        expect(':');
                        skipValue(depth + 1);
                    } while (consume(','));
                    expect('}');
                }
            } else if (current == '[') {
                offset++;
                whitespace();
                if (!consume(']')) {
                    do {
                        skipValue(depth + 1);
                    } while (consume(','));
                    expect(']');
                }
            } else if (source.startsWith("true", offset)) {
                offset += 4;
            } else if (source.startsWith("false", offset)) {
                offset += 5;
            } else if (source.startsWith("null", offset)) {
                offset += 4;
            } else if (current == '-' || (current >= '0' && current <= '9')) {
                if (current == '-') offset++;
                if (offset >= source.length()) throw invalid();
                char first = source.charAt(offset);
                if (first == '0') {
                    offset++;
                } else if (first >= '1' && first <= '9') {
                    do {
                        offset++;
                    } while (offset < source.length() && isDigit(source.charAt(offset)));
                } else {
                    throw invalid();
                }
                if (offset < source.length() && source.charAt(offset) == '.') {
                    offset++;
                    if (offset >= source.length() || !isDigit(source.charAt(offset))) throw invalid();
                    while (offset < source.length() && isDigit(source.charAt(offset))) offset++;
                }
                if (offset < source.length() && (source.charAt(offset) == 'e' || source.charAt(offset) == 'E')) {
                    offset++;
                    if (offset < source.length() && (source.charAt(offset) == '+' || source.charAt(offset) == '-')) {
                        offset++;
                    }
                    if (offset >= source.length() || !isDigit(source.charAt(offset))) throw invalid();
                    while (offset < source.length() && isDigit(source.charAt(offset))) offset++;
                }
            } else {
                throw invalid();
            }
        }

        private static boolean isDigit(char character) {
            return character >= '0' && character <= '9';
        }

        void finish() {
            whitespace();
            if (offset != source.length()) throw invalid();
        }

        IllegalArgumentException invalid() {
            return new IllegalArgumentException("The saved Space list is invalid.");
        }
    }
}
