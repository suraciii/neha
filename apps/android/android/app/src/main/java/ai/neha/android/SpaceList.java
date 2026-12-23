package ai.neha.android;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * The Spaces saved on this device, in the order they were added.
 *
 * <p>This class is plain Java: the list, its active origin, migration, and
 * serialization are unit-tested without Android or an HTTP stack. A hostname is
 * the saved Space's identity because Android's CookieManager shares cookies
 * across ports and schemes. The full origin is retained for navigation; an
 * invitation page is opened once and never saved.
 *
 * <p>A direct Space is saved under its canonical peer origin,
 * {@code https://<slug16>.p2p.neha.invalid}, with only its display name here.
 * The pairing itself, the session token, and the dial target live in
 * {@link SpaceStore}'s direct records, apart from this list's JSON.
 */
final class SpaceList {

    static final int MAX_SPACES = 20;
    static final String HOSTNAME_CONFLICT =
        "A Space with that hostname is already saved at a different address. Remove it before adding another.";

    private final List<String> origins = new ArrayList<>();
    private final Map<String, SpaceBootstrap> metadata = new HashMap<>();
    private final Map<String, String> directNames = new HashMap<>();
    private final Set<String> catalog = new HashSet<>();
    private final Set<String> dismissed = new LinkedHashSet<>();
    private String active;

    static SpaceList fromJson(String value) {
        if (value == null || value.trim().isEmpty()) return new SpaceList();
        Json json = new Json(value);
        json.expect('{');
        List<String> saved = new ArrayList<>();
        String savedActive = null;
        Map<String, MetadataEntry> savedMetadata = new LinkedHashMap<>();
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
        for (Map.Entry<String, MetadataEntry> entry : savedMetadata.entrySet()) {
            try {
                String origin = normalize(entry.getKey());
                MetadataEntry fields = entry.getValue();
                if (list.origins.contains(origin)) {
                    if (fields.direct && fields.addressMode == null) {
                        // A direct Space has no hosted topology; its name is
                        // all this list keeps for it. An entry claiming both
                        // keeps the hosted meaning, as before this field.
                        list.directNames.put(origin, fields.directName);
                    } else {
                        SpaceBootstrap info = SpaceBootstrap.of(
                            origin,
                            fields.addressMode,
                            fields.rootOrigin,
                            fields.customDomain
                        );
                        if (info != null) {
                            list.metadata.put(origin, info);
                            if (fields.catalog) list.catalog.add(origin);
                        }
                    }
                } else if (fields.dismissed) {
                    // A dismissed catalog Space keeps its tombstone without
                    // occupying a row in the saved list.
                    list.dismissed.add(origin);
                }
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
        dismissed.remove(origin);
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
        directNames.remove(origin);
        catalog.remove(origin);
        dismissed.add(origin);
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
            String previousDirectName = directNames.remove(from);
            boolean wasCatalog = catalog.remove(from);
            if (wasCatalog) catalog.add(to);
            if (dismissed.remove(from)) dismissed.add(to);
            if (previousDirectName != null && !directNames.containsKey(to)) {
                directNames.put(to, previousDirectName);
            } else if (previousMetadata != null && !metadata.containsKey(to)) {
                SpaceBootstrap migrated = SpaceBootstrap.of(
                    to,
                    previousMetadata.addressMode(),
                    previousMetadata.rootOrigin(),
                    previousMetadata.isCustomDomain()
                );
                if (migrated != null) metadata.put(to, migrated);
            }
            if (wasActive) active = to;
            return true;
        }
        if (indexOfHost(to) >= 0) return false;
        origins.set(index, to);
        SpaceBootstrap previousMetadata = metadata.remove(from);
        String previousDirectName = directNames.remove(from);
        boolean wasCatalog = catalog.remove(from);
        if (wasCatalog) catalog.add(to);
        if (dismissed.remove(from)) dismissed.add(to);
        if (previousDirectName != null) {
            directNames.put(to, previousDirectName);
        } else if (previousMetadata != null) {
            SpaceBootstrap migrated = SpaceBootstrap.of(
                to,
                previousMetadata.addressMode(),
                previousMetadata.rootOrigin(),
                previousMetadata.isCustomDomain()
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

    /** Whether the saved Space is reached over a direct connection. */
    boolean isDirect(String address) {
        try {
            return directNames.containsKey(normalize(address));
        } catch (IllegalArgumentException ignored) {
            return false;
        }
    }

    /** The name a direct Space was saved under, or null. */
    String directName(String address) {
        try {
            return directNames.get(normalize(address));
        } catch (IllegalArgumentException ignored) {
            return null;
        }
    }

    /**
     * Records a direct Space's display name. The origin must already be
     * saved, and a Space with hosted topology cannot also be direct.
     */
    boolean setDirect(String address, String name) {
        String origin = normalize(address);
        if (!origins.contains(origin) || metadata.containsKey(origin)) return false;
        String clean = name == null ? null : name.trim();
        if (clean != null && (clean.isEmpty() || clean.length() > 256)) return false;
        directNames.put(origin, clean);
        return true;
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

    /** Whether the saved Space is bound to a verified custom domain. */
    boolean isCustomDomainOrigin(String address) {
        SpaceBootstrap info = bootstrapOf(address);
        return info != null && info.isCustomDomain();
    }

    /** Verified custom-domain Space origins saved under {@code rootOrigin}. */
    java.util.Set<String> customDomainOriginsForRoot(String rootOrigin) {
        java.util.Set<String> result = new java.util.LinkedHashSet<>();
        String root = SpaceBootstrap.normalizeRootOrigin(rootOrigin);
        if (root == null) return result;
        for (String origin : origins) {
            SpaceBootstrap info = metadata.get(origin);
            if (
                info != null
                    && info.isSubdomain()
                    && info.isCustomDomain()
                    && root.equals(SpaceBootstrap.normalizeRootOrigin(info.rootOrigin()))
                    && SpaceBootstrap.isCustomSpaceOrigin(origin, root)
            ) {
                result.add(origin);
            }
        }
        return result;
    }

    boolean setBootstrap(String address, SpaceBootstrap bootstrap) {
        String origin = normalize(address);
        if (!origins.contains(origin)) return false;
        if (bootstrap == null) {
            metadata.remove(origin);
            return true;
        }
        if (directNames.containsKey(origin)) return false;
        SpaceBootstrap validated = SpaceBootstrap.of(
            origin,
            bootstrap.addressMode(),
            bootstrap.rootOrigin(),
            bootstrap.isCustomDomain()
        );
        if (validated == null) return false;
        metadata.put(origin, validated);
        return true;
    }

    /** Whether the saved Space was added by a Hosted Deployment catalog sync. */
    boolean isCatalogOrigin(String address) {
        try {
            return catalog.contains(normalize(address));
        } catch (IllegalArgumentException ignored) {
            return false;
        }
    }

    /** Whether the User removed this catalog origin and no sync may re-add it. */
    boolean isDismissed(String address) {
        try {
            return dismissed.contains(normalize(address));
        } catch (IllegalArgumentException ignored) {
            return false;
        }
    }

    /**
     * The deployment roots this list may sync its catalog from.
     *
     * Only metadata a Space's bootstrap actually verified names a root: a
     * Subdomain Space names its deployment root, and a SingleOrigin Space is
     * its own deployment root. A legacy or Local Space with no verified hosted
     * topology contributes none.
     */
    List<String> deploymentRoots() {
        List<String> roots = new ArrayList<>();
        for (String origin : origins) {
            SpaceBootstrap info = metadata.get(origin);
            if (info == null) continue;
            String root = null;
            if (info.isSubdomain()) {
                String declared = SpaceBootstrap.normalizeRootOrigin(info.rootOrigin());
                if (
                    declared != null
                        && (SpaceBootstrap.isDirectSubdomainOf(origin, declared)
                            || (info.isCustomDomain()
                                && SpaceBootstrap.isCustomSpaceOrigin(origin, declared)))
                ) {
                    root = declared;
                }
            } else if (info.isSingleOrigin()) {
                root = SpaceBootstrap.normalizeRootOrigin(origin);
            }
            if (root != null && !roots.contains(root)) roots.add(root);
        }
        return roots;
    }

    /** Whether one saved SingleOrigin Space makes {@code rootOrigin} its root. */
    boolean isSingleOriginRoot(String rootOrigin) {
        String root = SpaceBootstrap.normalizeRootOrigin(rootOrigin);
        if (root == null) return false;
        for (String origin : origins) {
            SpaceBootstrap info = metadata.get(origin);
            if (origin.equals(root) && info != null && info.isSingleOrigin()) return true;
        }
        return false;
    }

    /**
     * Adds one catalog Space without changing the active selection.
     *
     * A hostname conflict, an invalid topology, or the Space cap refuses the
     * addition. A dismissed origin is notable only through its caller.
     */
    boolean addCatalogSpace(String origin, SpaceBootstrap bootstrap) {
        String normalized = normalize(origin);
        if (bootstrap == null) return false;
        SpaceBootstrap validated = SpaceBootstrap.of(
            normalized,
            bootstrap.addressMode(),
            bootstrap.rootOrigin(),
            bootstrap.isCustomDomain()
        );
        if (validated == null) return false;
        if (origins.contains(normalized)) return false;
        if (indexOfHost(normalized) >= 0) return false;
        if (origins.size() >= MAX_SPACES) return false;
        origins.add(normalized);
        metadata.put(normalized, validated);
        catalog.add(normalized);
        dismissed.remove(normalized);
        return true;
    }

    /**
     * Records verified topology on an already saved Space without changing its
     * catalog flag or active selection. Returns whether the metadata changed.
     */
    boolean refreshCatalogMetadata(String address, SpaceBootstrap bootstrap) {
        String origin = normalize(address);
        if (!origins.contains(origin) || bootstrap == null || directNames.containsKey(origin)) return false;
        SpaceBootstrap validated = SpaceBootstrap.of(
            origin,
            bootstrap.addressMode(),
            bootstrap.rootOrigin(),
            bootstrap.isCustomDomain()
        );
        if (validated == null) return false;
        SpaceBootstrap previous = metadata.get(origin);
        boolean same =
            previous != null
                && previous.addressMode().equals(validated.addressMode())
                && previous.isCustomDomain() == validated.isCustomDomain()
                && ((previous.rootOrigin() == null && validated.rootOrigin() == null)
                    || (previous.rootOrigin() != null
                        && previous.rootOrigin().equals(validated.rootOrigin())));
        if (same) return false;
        metadata.put(origin, validated);
        return true;
    }

    /** Removes one catalog-managed Space the Deployment no longer lists. */
    boolean removeCatalogEntry(String address) {
        try {
            return removeQuietly(normalize(address));
        } catch (IllegalArgumentException ignored) {
            return false;
        }
    }

    /**
     * Drops entries a SingleOrigin deployment can never have: subdomain rows
     * under that root and catalog rows beneath it. Other rows and the active
     * SingleOrigin Space stay.
     */
    boolean healSingleOrigin(String rootOrigin) {
        String root = SpaceBootstrap.normalizeRootOrigin(rootOrigin);
        if (root == null) return false;
        boolean changed = false;
        for (String origin : new ArrayList<>(origins)) {
            if (origin.equals(root)) continue;
            SpaceBootstrap info = metadata.get(origin);
            boolean subdomainOfRoot =
                info != null && info.isSubdomain() && root.equals(info.rootOrigin());
            boolean catalogUnderRoot =
                catalog.contains(origin) && SpaceBootstrap.isDirectSubdomainOf(origin, root);
            if ((subdomainOfRoot || catalogUnderRoot) && removeQuietly(origin)) changed = true;
        }
        return changed;
    }

    private boolean removeQuietly(String origin) {
        if (!origins.remove(origin)) return false;
        metadata.remove(origin);
        directNames.remove(origin);
        catalog.remove(origin);
        if (origin.equals(active)) active = null;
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
        if (!metadata.isEmpty() || !directNames.isEmpty() || !catalog.isEmpty() || !dismissed.isEmpty()) {
            json.append(",\"metadata\":{");
            boolean first = true;
            for (String origin : origins) {
                SpaceBootstrap info = metadata.get(origin);
                boolean isCatalog = catalog.contains(origin);
                boolean isDirect = directNames.containsKey(origin);
                if (info == null && !isCatalog && !isDirect) continue;
                if (!first) json.append(',');
                first = false;
                quote(json, origin);
                json.append(":{\"address_mode\":");
                if (info == null || isDirect) {
                    json.append("null");
                } else {
                    quote(json, info.addressMode());
                }
                json.append(",\"root_origin\":");
                if (info == null || isDirect || info.rootOrigin() == null) {
                    json.append("null");
                } else {
                    quote(json, info.rootOrigin());
                }
                if (isDirect) {
                    json.append(",\"direct\":true,\"name\":");
                    String name = directNames.get(origin);
                    if (name == null) {
                        json.append("null");
                    } else {
                        quote(json, name);
                    }
                }
                if (info != null && !isDirect && info.isCustomDomain()) {
                    json.append(",\"custom_domain\":true");
                }
                if (isCatalog) json.append(",\"catalog\":true");
                json.append('}');
            }
            for (String origin : dismissed) {
                if (origins.contains(origin)) continue;
                if (!first) json.append(',');
                first = false;
                quote(json, origin);
                json.append(":{\"dismissed\":true}");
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
    private static final class MetadataEntry {
        final String addressMode;
        final String rootOrigin;
        final boolean customDomain;
        final boolean catalog;
        final boolean dismissed;
        final boolean direct;
        final String directName;

        MetadataEntry(
            String addressMode,
            String rootOrigin,
            boolean customDomain,
            boolean catalog,
            boolean dismissed,
            boolean direct,
            String directName
        ) {
            this.addressMode = addressMode;
            this.rootOrigin = rootOrigin;
            this.customDomain = customDomain;
            this.catalog = catalog;
            this.dismissed = dismissed;
            this.direct = direct;
            this.directName = directName;
        }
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

        void metadataMap(Map<String, MetadataEntry> target) {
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
                MetadataEntry fields = metadataEntry();
                if (fields != null) target.put(origin, fields);
            } while (consume(','));
            expect('}');
        }

        private MetadataEntry metadataEntry() {
            whitespace();
            if (offset + 4 <= source.length() && source.startsWith("null", offset)) {
                offset += 4;
                return null;
            }
            expect('{');
            String addressMode = null;
            String rootOrigin = null;
            boolean customDomain = false;
            boolean catalog = false;
            boolean dismissed = false;
            boolean direct = false;
            String directName = null;
            whitespace();
            if (!consume('}')) {
                do {
                    String key = string();
                    expect(':');
                    if ("address_mode".equals(key)) {
                        addressMode = nullableString();
                    } else if ("root_origin".equals(key)) {
                        rootOrigin = nullableString();
                    } else if ("custom_domain".equals(key)) {
                        customDomain = booleanValue();
                    } else if ("catalog".equals(key)) {
                        catalog = booleanValue();
                    } else if ("dismissed".equals(key)) {
                        dismissed = booleanValue();
                    } else if ("direct".equals(key)) {
                        direct = booleanValue();
                    } else if ("name".equals(key)) {
                        directName = nullableString();
                    } else {
                        skipValue(0);
                    }
                } while (consume(','));
                expect('}');
            }
            return new MetadataEntry(
                addressMode,
                rootOrigin,
                customDomain,
                catalog,
                dismissed,
                direct,
                directName
            );
        }

        private boolean booleanValue() {
            whitespace();
            if (source.startsWith("true", offset)) {
                offset += 4;
                return true;
            }
            if (source.startsWith("false", offset)) {
                offset += 5;
                return false;
            }
            throw invalid();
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
