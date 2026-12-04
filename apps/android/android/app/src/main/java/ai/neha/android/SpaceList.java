package ai.neha.android;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

/**
 * The Spaces saved on this device, in the order they were added.
 *
 * <p>This class is plain Java: the list, its active origin, migration, and
 * serialization are unit-tested without Android or an HTTP stack. The origin is
 * the only address retained; an invitation page is opened once and never saved.
 */
final class SpaceList {

    static final int MAX_SPACES = 20;

    private final List<String> origins = new ArrayList<>();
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
        json.whitespace();
        if (!json.consume('}')) {
            do {
                String key = json.string();
                json.expect(':');
                if ("origins".equals(key)) {
                    saved.addAll(json.stringArray());
                } else if ("active".equals(key)) {
                    savedActive = json.nullableString();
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

    /** Adds an origin, or activates it without duplicating or reordering it. */
    boolean add(String address) {
        String origin = normalize(address);
        if (!origins.contains(origin)) {
            if (origins.size() >= MAX_SPACES) return false;
            origins.add(origin);
        }
        active = origin;
        return true;
    }

    /** Selects only an origin already present in the saved list. */
    boolean switchTo(String address) {
        String origin = normalize(address);
        if (!origins.contains(origin)) return false;
        active = origin;
        return true;
    }

    /** Forgets an origin. Forgetting the active origin leaves no selection. */
    boolean forget(String address) {
        String origin = normalize(address);
        if (!origins.remove(origin)) return false;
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
        if (from.equals(to)) return true;

        boolean wasActive = from.equals(active);
        if (origins.contains(to)) {
            origins.remove(index);
            if (wasActive) active = to;
        } else {
            origins.set(index, to);
            if (wasActive) active = to;
        }
        return true;
    }

    List<String> origins() {
        return Collections.unmodifiableList(new ArrayList<>(origins));
    }

    String activeOrigin() {
        return active;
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
        return json.append('}').toString();
    }

    private static String normalize(String address) {
        return SpaceAddress.parse(address).origin();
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

        void finish() {
            whitespace();
            if (offset != source.length()) throw invalid();
        }

        IllegalArgumentException invalid() {
            return new IllegalArgumentException("The saved Space list is invalid.");
        }
    }
}
