package ai.neha.android;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * A small JSON reader for the shapes the direct-access code reads and writes.
 *
 * <p>Objects become {@link Map}s with String keys in document order, arrays
 * become {@link List}s, and scalars become String, Long, Double, Boolean, or
 * null. Nesting and input length are bounded so a hostile answer cannot
 * exhaust the stack. It is plain Java so the parsers that use it are
 * unit-tested without Android; {@code org.json} is a stub in unit tests.
 */
final class JsonValues {

    static final int MAX_LENGTH = 256 * 1024;
    private static final int MAX_DEPTH = 16;

    private final String source;
    private int offset;

    private JsonValues(String source) {
        this.source = source;
    }

    /** Parses one JSON document, or throws {@link IllegalArgumentException}. */
    static Object parse(String json) {
        if (json == null) throw invalid();
        String text = json.trim();
        if (text.isEmpty() || text.length() > MAX_LENGTH) throw invalid();
        JsonValues parser = new JsonValues(text);
        Object value = parser.value(0);
        parser.whitespace();
        if (parser.offset != parser.source.length()) throw invalid();
        return value;
    }

    /** Parses one JSON object; any other document is refused. */
    static Map<String, Object> parseObject(String json) {
        Object value = parse(json);
        if (!(value instanceof Map)) throw invalid();
        @SuppressWarnings("unchecked")
        Map<String, Object> object = (Map<String, Object>) value;
        return object;
    }

    /** The String a map holds under {@code key}, or null for any other shape. */
    static String string(Map<String, Object> object, String key) {
        Object value = object.get(key);
        return value instanceof String ? (String) value : null;
    }

    /** The List a map holds under {@code key}, or null for any other shape. */
    @SuppressWarnings("unchecked")
    static List<Object> array(Map<String, Object> object, String key) {
        Object value = object.get(key);
        return value instanceof List ? (List<Object>) value : null;
    }

    /** The Map a map holds under {@code key}, or null for any other shape. */
    @SuppressWarnings("unchecked")
    static Map<String, Object> object(Map<String, Object> object, String key) {
        Object value = object.get(key);
        return value instanceof Map ? (Map<String, Object>) value : null;
    }

    /** The integral number a map holds under {@code key}, or null. */
    static Long integer(Map<String, Object> object, String key) {
        Object value = object.get(key);
        if (value instanceof Long) return (Long) value;
        if (value instanceof Double) {
            double number = (Double) value;
            if (number == Math.rint(number) && !Double.isInfinite(number)) return (long) number;
        }
        return null;
    }

    /** Appends {@code value} as a JSON string. */
    static void quote(StringBuilder out, String value) {
        out.append('"');
        for (int index = 0; index < value.length(); index++) {
            char character = value.charAt(index);
            switch (character) {
                case '"':
                    out.append("\\\"");
                    break;
                case '\\':
                    out.append("\\\\");
                    break;
                case '\b':
                    out.append("\\b");
                    break;
                case '\f':
                    out.append("\\f");
                    break;
                case '\n':
                    out.append("\\n");
                    break;
                case '\r':
                    out.append("\\r");
                    break;
                case '\t':
                    out.append("\\t");
                    break;
                default:
                    if (character < 0x20 || character > 0x7e && character < 0xa0) {
                        out.append("\\u");
                        String hex = Integer.toHexString(character);
                        for (int padding = hex.length(); padding < 4; padding++) out.append('0');
                        out.append(hex);
                    } else {
                        out.append(character);
                    }
                    break;
            }
        }
        out.append('"');
    }

    private Object value(int depth) {
        if (depth > MAX_DEPTH) throw invalid();
        whitespace();
        if (offset >= source.length()) throw invalid();
        char current = source.charAt(offset);
        switch (current) {
            case '{':
                return object(depth);
            case '[':
                return array(depth);
            case '"':
                return string();
            case 't':
                literal("true");
                return Boolean.TRUE;
            case 'f':
                literal("false");
                return Boolean.FALSE;
            case 'n':
                literal("null");
                return null;
            default:
                if (current == '-' || (current >= '0' && current <= '9')) return number();
                throw invalid();
        }
    }

    private Map<String, Object> object(int depth) {
        offset++;
        Map<String, Object> members = new LinkedHashMap<>();
        whitespace();
        if (consume('}')) return members;
        do {
            whitespace();
            String key = string();
            whitespace();
            expect(':');
            members.put(key, value(depth + 1));
        } while (consume(','));
        expect('}');
        return members;
    }

    private List<Object> array(int depth) {
        offset++;
        List<Object> items = new ArrayList<>();
        whitespace();
        if (consume(']')) return items;
        do {
            items.add(value(depth + 1));
        } while (consume(','));
        expect(']');
        return items;
    }

    private String string() {
        expect('"');
        StringBuilder value = new StringBuilder();
        while (offset < source.length()) {
            char current = source.charAt(offset++);
            if (current == '"') return value.toString();
            if (current < 0x20) throw invalid();
            if (current != '\\') {
                value.append(current);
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
                    for (int index = 0; index < 4; index++) {
                        char digit = hex.charAt(index);
                        boolean hexDigit = (digit >= '0' && digit <= '9')
                            || (digit >= 'a' && digit <= 'f')
                            || (digit >= 'A' && digit <= 'F');
                        if (!hexDigit) throw invalid();
                    }
                    value.append((char) Integer.parseInt(hex, 16));
                    offset += 4;
                    break;
                default:
                    throw invalid();
            }
        }
        throw invalid();
    }

    private Object number() {
        int start = offset;
        if (source.charAt(offset) == '-') offset++;
        if (offset >= source.length()) throw invalid();
        if (source.charAt(offset) == '0') {
            offset++;
        } else if (source.charAt(offset) >= '1' && source.charAt(offset) <= '9') {
            while (offset < source.length() && isDigit(source.charAt(offset))) offset++;
        } else {
            throw invalid();
        }
        boolean integral = true;
        if (offset < source.length() && source.charAt(offset) == '.') {
            integral = false;
            offset++;
            if (offset >= source.length() || !isDigit(source.charAt(offset))) throw invalid();
            while (offset < source.length() && isDigit(source.charAt(offset))) offset++;
        }
        if (offset < source.length() && (source.charAt(offset) == 'e' || source.charAt(offset) == 'E')) {
            integral = false;
            offset++;
            if (offset < source.length() && (source.charAt(offset) == '+' || source.charAt(offset) == '-')) offset++;
            if (offset >= source.length() || !isDigit(source.charAt(offset))) throw invalid();
            while (offset < source.length() && isDigit(source.charAt(offset))) offset++;
        }
        String text = source.substring(start, offset);
        if (integral) {
            try {
                return Long.parseLong(text);
            } catch (NumberFormatException tooLarge) {
                return Double.parseDouble(text);
            }
        }
        double parsed = Double.parseDouble(text);
        if (Double.isInfinite(parsed) || Double.isNaN(parsed)) throw invalid();
        return parsed;
    }

    private void literal(String word) {
        if (!source.startsWith(word, offset)) throw invalid();
        offset += word.length();
    }

    private void expect(char expected) {
        whitespace();
        if (offset >= source.length() || source.charAt(offset) != expected) throw invalid();
        offset++;
    }

    private boolean consume(char expected) {
        whitespace();
        if (offset < source.length() && source.charAt(offset) == expected) {
            offset++;
            return true;
        }
        return false;
    }

    private void whitespace() {
        while (offset < source.length()) {
            char current = source.charAt(offset);
            if (current != ' ' && current != '\n' && current != '\r' && current != '\t') break;
            offset++;
        }
    }

    private static boolean isDigit(char character) {
        return character >= '0' && character <= '9';
    }

    private static IllegalArgumentException invalid() {
        return new IllegalArgumentException("Invalid JSON.");
    }
}
