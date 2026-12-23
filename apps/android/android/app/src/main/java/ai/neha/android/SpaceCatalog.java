package ai.neha.android;

import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * The Hosted Deployment catalog a signed-in Account can open.
 *
 * <p>A Hosted Deployment answers {@code GET /api/host/spaces} with the active
 * Spaces its Account may open. This class parses that answer and merges it
 * into the saved {@link SpaceList} the same way the Desktop shell's
 * {@code mergeCatalog} does: only active Spaces are added, their addresses
 * become direct subdomains of the deployment root, a Space the User removed
 * stays removed, and a catalog-managed Space the Deployment dropped leaves the
 * list. It is plain Java with no Android or JSON library dependency so every
 * rule is unit-tested without a device.
 */
final class SpaceCatalog {

    /** The most catalog rows one deployment may return; a larger answer is refused. */
    static final int MAX_ENTRIES = 100;

    /** One active Space row from the deployment catalog. */
    static final class Entry {
        final String address;
        final String name;
        final String status;
        final String url;

        Entry(String address, String name, String status, String url) {
            this.address = address;
            this.name = name;
            this.status = status;
            this.url = url;
        }
    }

    private SpaceCatalog() {}

    /** Parses one {@code /api/host/spaces} answer, or null when it is unusable. */
    static List<Entry> parse(String json) {
        if (json == null) return null;
        try {
            Json parser = new Json(json);
            parser.expect('{');
            List<Entry> spaces = null;
            boolean seenSpaces = false;
            parser.whitespace();
            if (!parser.consume('}')) {
                do {
                    String key = parser.string();
                    parser.expect(':');
                    if ("spaces".equals(key)) {
                        if (seenSpaces) return null;
                        seenSpaces = true;
                        spaces = parser.spacesArray();
                    } else {
                        parser.skipValue(0);
                    }
                } while (parser.consume(','));
                parser.expect('}');
            }
            parser.finish();
            if (!seenSpaces || spaces == null || spaces.size() > MAX_ENTRIES) return null;
            return spaces;
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    /** The deployment roots worth reading for one saved list. */
    static List<String> deploymentRoots(SpaceList list) {
        return list == null ? new ArrayList<>() : list.deploymentRoots();
    }

    /**
     * Merges one deployment's catalog answer into {@code list}, returning
     * whether the saved list changed.
     */
    static boolean merge(SpaceList list, String rootOrigin, String json) {
        List<Entry> spaces = parse(json);
        if (spaces == null) return false;
        return mergeEntries(list, rootOrigin, spaces);
    }

    /**
     * Merges parsed catalog rows into {@code list}, mirroring the Desktop
     * shell's {@code mergeCatalog} for Subdomain and SingleOrigin deployments.
     */
    static boolean mergeEntries(SpaceList list, String rootOrigin, List<Entry> spaces) {
        if (list == null || spaces == null) return false;
        String root = SpaceBootstrap.normalizeRootOrigin(rootOrigin);
        if (root == null) return false;

        // A SingleOrigin deployment answers its own catalog with its one
        // default Space, whose address is not a subdomain. The saved
        // SingleOrigin Space at this root already identifies it.
        boolean singleOrigin = list.isSingleOriginRoot(root);
        if (!singleOrigin) {
            for (Entry space : spaces) {
                String address = space.address == null
                    ? ""
                    : space.address.trim().toLowerCase(Locale.ROOT);
                if (!"default".equals(address)) continue;
                if (space.url != null && root.equals(SpaceAddress.originOf(space.url))) {
                    singleOrigin = true;
                    break;
                }
            }
        }
        if (singleOrigin) return list.healSingleOrigin(root);

        Map<String, SpaceBootstrap> wanted = new LinkedHashMap<>();
        for (Entry space : spaces) {
            if (space.address == null || space.address.trim().isEmpty()) return false;
            if (space.status != null && !"active".equals(space.status)) continue;
            String origin = null;
            SpaceBootstrap bootstrap = null;
            if (space.url != null && !space.url.trim().isEmpty()) {
                String candidate = SpaceAddress.originOf(space.url);
                if (candidate != null && SpaceBootstrap.isCustomSpaceOrigin(candidate, root)) {
                    // Never allow one deployment's catalog to hijack an origin
                    // already saved as SingleOrigin, Direct, unstamped, or
                    // owned by another deployment root.
                    if (list.contains(candidate)) {
                        SpaceBootstrap existing = list.bootstrapOf(candidate);
                        boolean ownedHere =
                            !list.isDirect(candidate)
                                && existing != null
                                && existing.isSubdomain()
                                && root.equals(SpaceBootstrap.normalizeRootOrigin(existing.rootOrigin()));
                        if (!ownedHere) continue;
                    }
                    origin = candidate;
                    bootstrap = SpaceBootstrap.of(
                        candidate,
                        SpaceBootstrap.MODE_SUBDOMAIN,
                        root,
                        true
                    );
                }
            }
            if (origin == null) {
                origin = SpaceBootstrap.subdomainOrigin(root, space.address);
                if (origin == null) return false;
                bootstrap = SpaceBootstrap.of(origin, SpaceBootstrap.MODE_SUBDOMAIN, root);
            }
            if (bootstrap == null) return false;
            wanted.put(origin, bootstrap);
        }

        boolean changed = false;
        // A catalog-managed Space the deployment no longer lists leaves the
        // saved list; a Space the User added here stays.
        for (String existing : new ArrayList<>(list.origins())) {
            SpaceBootstrap existingInfo = list.bootstrapOf(existing);
            boolean underRoot =
                SpaceBootstrap.isDirectSubdomainOf(existing, root)
                    || (existingInfo != null
                        && existingInfo.isCustomDomain()
                        && root.equals(SpaceBootstrap.normalizeRootOrigin(existingInfo.rootOrigin())));
            if (!wanted.containsKey(existing)
                && list.isCatalogOrigin(existing)
                && underRoot
                && list.removeCatalogEntry(existing)) {
                changed = true;
            }
        }
        for (Map.Entry<String, SpaceBootstrap> item : wanted.entrySet()) {
            String origin = item.getKey();
            SpaceBootstrap bootstrap = item.getValue();
            if (list.contains(origin)) {
                if (list.refreshCatalogMetadata(origin, bootstrap)) changed = true;
            } else if (!list.isDismissed(origin) && list.addCatalogSpace(origin, bootstrap)) {
                changed = true;
            }
        }
        return changed;
    }

    /** Minimal strict RFC 8259 JSON reader with value skipping; no org.json needed. */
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
                        for (int index = 0; index < hex.length(); index++) {
                            if (!isHex(hex.charAt(index))) throw invalid();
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

        String nullableString() {
            whitespace();
            if (offset < source.length() && source.startsWith("null", offset)) {
                offset += 4;
                return null;
            }
            return string();
        }

        List<Entry> spacesArray() {
            expect('[');
            List<Entry> values = new ArrayList<>();
            whitespace();
            if (consume(']')) return values;
            do {
                values.add(spaceEntry());
            } while (consume(','));
            expect(']');
            return values;
        }

        private Entry spaceEntry() {
            whitespace();
            if (offset >= source.length() || source.charAt(offset) != '{') throw invalid();
            offset++;
            String address = null;
            String name = null;
            String status = null;
            String url = null;
            whitespace();
            if (!consume('}')) {
                do {
                    String key = string();
                    expect(':');
                    if ("address".equals(key)) {
                        address = nullableString();
                    } else if ("name".equals(key)) {
                        name = nullableString();
                    } else if ("status".equals(key)) {
                        status = nullableString();
                    } else if ("url".equals(key)) {
                        url = nullableString();
                    } else {
                        skipValue(0);
                    }
                } while (consume(','));
                expect('}');
            }
            return new Entry(address, name, status, url);
        }

        void skipValue(int depth) {
            if (depth > 32) throw invalid();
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
            } else if (current == '-' || isDigit(current)) {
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

        void finish() {
            whitespace();
            if (offset != source.length()) throw invalid();
        }

        private static boolean isDigit(char character) {
            return character >= '0' && character <= '9';
        }

        private static boolean isHex(char character) {
            return isDigit(character)
                || (character >= 'a' && character <= 'f')
                || (character >= 'A' && character <= 'F');
        }

        private static IllegalArgumentException invalid() {
            return new IllegalArgumentException("Invalid catalog JSON.");
        }
    }
}
