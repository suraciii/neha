package ai.neha.android;

import java.math.BigInteger;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * The official Android release manifest.
 *
 * <p>This class is plain Java. It owns the wire contract and the forward-only
 * version comparison so both can be tested without Android or an HTTP stack.
 */
final class UpdateManifest {

    static final long MAX_APK_BYTES = 128L * 1024L * 1024L;
    private static final String INVALID = "The update manifest is invalid.";
    private static final String NUMBER = "(0|[1-9][0-9]*)";
    private static final String VERSION_BODY =
        NUMBER + "\\." + NUMBER + "\\." + NUMBER + "(?:-beta\\.(" + NUMBER + "))?";
    private static final Pattern VERSION = Pattern.compile("^" + VERSION_BODY + "$");
    private static final Pattern APK = Pattern.compile("^Neha-(" + VERSION_BODY + ")-release\\.apk$");
    private static final String NIGHTLY_VERSION_BODY =
        "0\\.0\\.([1-9][0-9]*)-ci\\.g([0-9a-f]{7})";
    private static final Pattern NIGHTLY_VERSION =
        Pattern.compile("^" + NIGHTLY_VERSION_BODY + "$");
    private static final Pattern NIGHTLY_APK =
        Pattern.compile("^Neha-(" + NIGHTLY_VERSION_BODY + ")-release\\.apk$");
    private static final Pattern SHA256 = Pattern.compile("^[0-9a-f]{64}$");
    // The releases feed names each release's tag in its official alternate
    // link. Read only that element's href, with the closing quote as its end
    // boundary: a title is editable, the entry id is not the distribution
    // link, and an entry's HTML content may quote any third-party URL.
    private static final Pattern FEED_TAG_LINK = Pattern.compile(
        "<link\\b[^>]*\\bhref=\"https://github\\.com/suraciii/neha/releases/tag/"
            + "(v[0-9]+\\.[0-9]+\\.[0-9]+(?:-beta\\.[0-9]+)?)\""
    );
    private static final Pattern FEED_CONTENT = Pattern.compile(
        "<content\\b[^>]*>.*?</content>",
        Pattern.DOTALL
    );
    private static final String REPOSITORY = "https://github.com/suraciii/neha";
    private static final String RELEASES = REPOSITORY + "/releases";
    private static final String COMMITS = REPOSITORY + "/commits/main";
    private static final String NIGHTLY_INSTALL = REPOSITORY + "/blob/main/docs/install.md#release-channels";
    private static final int MIN_YEAR = 2026;
    private static final int MAX_YEAR = 2214;
    private static final int MAX_MONTH = 12;
    private static final int MAX_SEQUENCE = 999;
    private static final int MAX_BETA = 98;
    private static final int MAX_NIGHTLY_RUN = 65535;

    private final String version;
    private final int versionCode;
    private final int minSdk;
    private final String apk;
    private final long size;
    private final String sha256;
    private final boolean nightly;

    private UpdateManifest(
        String version,
        int versionCode,
        int minSdk,
        String apk,
        long size,
        String sha256,
        boolean nightly
    ) {
        this.version = version;
        this.versionCode = versionCode;
        this.minSdk = minSdk;
        this.apk = apk;
        this.size = size;
        this.sha256 = sha256;
        this.nightly = nightly;
    }

    static UpdateManifest parse(String source) {
        return parse(source, null);
    }

    /** Parses only a Release (Stable or Beta) manifest; Nightly manifests are rejected. */
    static UpdateManifest parseRelease(String source) {
        return parse(source, Boolean.FALSE);
    }

    /** Parses only a Nightly manifest; Release manifests are rejected. */
    static UpdateManifest parseNightly(String source) {
        return parse(source, Boolean.TRUE);
    }

    private static UpdateManifest parse(String source, Boolean requiredNightly) {
        if (source == null) throw invalid();
        JsonValues json = JsonValues.reader(source);
        json.expect('{');
        String version = null;
        Integer versionCode = null;
        Integer minSdk = null;
        String apk = null;
        Long size = null;
        String sha256 = null;
        boolean seenVersion = false;
        boolean seenVersionCode = false;
        boolean seenMinSdk = false;
        boolean seenApk = false;
        boolean seenSize = false;
        boolean seenSha256 = false;
        json.whitespace();
        if (!json.consume('}')) {
            do {
                String key = json.string();
                json.expect(':');
                if ("version".equals(key)) {
                    if (seenVersion) throw invalid();
                    seenVersion = true;
                    version = json.string();
                } else if ("versionCode".equals(key)) {
                    if (seenVersionCode) throw invalid();
                    seenVersionCode = true;
                    versionCode = json.positiveInt();
                } else if ("minSdk".equals(key)) {
                    if (seenMinSdk) throw invalid();
                    seenMinSdk = true;
                    minSdk = json.positiveInt();
                } else if ("apk".equals(key)) {
                    if (seenApk) throw invalid();
                    seenApk = true;
                    apk = json.string();
                } else if ("size".equals(key)) {
                    if (seenSize) throw invalid();
                    seenSize = true;
                    size = json.positiveLong();
                } else if ("sha256".equals(key)) {
                    if (seenSha256) throw invalid();
                    seenSha256 = true;
                    sha256 = json.string();
                } else {
                    throw invalid();
                }
            } while (json.consume(','));
            json.expect('}');
        }
        json.finish();

        if (!seenVersion || !seenVersionCode || !seenMinSdk || !seenApk || !seenSize || !seenSha256) {
            throw invalid();
        }
        boolean releaseVersion = VERSION.matcher(version).matches();
        boolean nightlyVersion = NIGHTLY_VERSION.matcher(version).matches();
        if (requiredNightly != null && requiredNightly.booleanValue() != nightlyVersion) {
            throw invalid();
        }
        if (!releaseVersion && !nightlyVersion) throw invalid();
        if (size <= 0 || size > MAX_APK_BYTES) throw invalid();
        if (!SHA256.matcher(sha256).matches()) throw invalid();
        if (nightlyVersion) {
            if (versionCode != nightlyRunOf(version)) throw invalid();
            Matcher apkMatcher = NIGHTLY_APK.matcher(apk);
            if (!apkMatcher.matches() || !version.equals(apkMatcher.group(1))) throw invalid();
            return new UpdateManifest(version, versionCode, minSdk, apk, size, sha256, true);
        }
        Matcher apkMatcher = APK.matcher(apk);
        // The APK pattern's outer group is the whole version, before its components.
        if (!apkMatcher.matches() || !version.equals(apkMatcher.group(1))) throw invalid();
        if (versionCode != versionCodeOf(version)) throw invalid();

        return new UpdateManifest(version, versionCode, minSdk, apk, size, sha256, false);
    }

    String version() {
        return version;
    }

    int versionCode() {
        return versionCode;
    }

    int minSdk() {
        return minSdk;
    }

    String apk() {
        return apk;
    }

    long size() {
        return size;
    }

    String sha256() {
        return sha256;
    }

    boolean isNightly() {
        return nightly;
    }

    int nightlyRun() {
        if (!nightly) throw invalid();
        return nightlyRunOf(version);
    }

    boolean isCompatibleWith(int deviceSdk) {
        return minSdk <= deviceSdk;
    }

    /**
     * Both the deterministic code and the human-readable version must advance
     * within the same track; Release and Nightly manifests never cross tracks.
     */
    boolean isNewerThan(int currentVersionCode, String currentVersionName) {
        if (currentVersionCode <= 0 || currentVersionName == null) return false;
        if (nightly) {
            if (!isNightlyVersion(currentVersionName)) return false;
            if (versionCode <= currentVersionCode) return false;
            return nightlyRunOf(version) > nightlyRunOf(currentVersionName);
        }
        try {
            versionCodeOf(currentVersionName);
        } catch (IllegalArgumentException notStable) {
            // A development or nightly build name never matches a Stable release.
            return false;
        }
        if (versionCode <= currentVersionCode) return false;
        return compareVersions(version, currentVersionName) > 0;
    }

    String apkUrl() {
        if (nightly) {
            throw new IllegalArgumentException("Nightly updates need the Nightly feed URL.");
        }
        return apkUrl(RELEASES);
    }

    String apkUrl(String baseUrl) {
        if (nightly) {
            if (baseUrl == null || baseUrl.trim().isEmpty()) {
                throw new IllegalArgumentException("Nightly updates need the Nightly feed URL.");
            }
            return baseUrl.trim().replaceAll("/+$", "") + "/" + apk;
        }
        String base = (baseUrl == null || baseUrl.trim().isEmpty())
            ? RELEASES
            : baseUrl.trim().replaceAll("/+$", "");
        return base + "/download/v" + version + "/" + apk;
    }

    static String releasesPageUrl() {
        return RELEASES;
    }

    static String changesUrl() {
        return COMMITS;
    }

    static String nightlyInstallUrl() {
        return NIGHTLY_INSTALL;
    }

    static String releasePageUrl(String version) {
        if (isNightlyVersion(version)) return COMMITS;
        return RELEASES + "/tag/v" + version;
    }

    static boolean isApkName(String value) {
        return value != null
            && (APK.matcher(value).matches() || NIGHTLY_APK.matcher(value).matches());
    }

    static String versionInApkName(String value) {
        if (value == null) return null;
        Matcher matcher = APK.matcher(value);
        if (matcher.matches()) return matcher.group(1);
        matcher = NIGHTLY_APK.matcher(value);
        return matcher.matches() ? matcher.group(1) : null;
    }

    /** Strict Nightly version parser: `0.0.<run>-ci.g<sha7>` with run 1..65535. */
    static int nightlyRunOf(String version) {
        if (version == null) throw invalid();
        Matcher matcher = NIGHTLY_VERSION.matcher(version);
        if (!matcher.matches()) throw invalid();
        BigInteger run = new BigInteger(matcher.group(1));
        if (run.signum() <= 0 || run.compareTo(BigInteger.valueOf(MAX_NIGHTLY_RUN)) > 0) {
            throw invalid();
        }
        return run.intValue();
    }

    static boolean isNightlyVersion(String value) {
        if (value == null) return false;
        try {
            nightlyRunOf(value);
            return true;
        } catch (IllegalArgumentException invalidOrOutOfRange) {
            return false;
        }
    }

    /**
     * The one deterministic Android version-code formula used by releases and cache cleanup.
     *
     * <p>The code is {@code (YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + P},
     * where {@code P} is the Beta number {@code 1..98} or {@code 99} for a Stable
     * release. It stays inside a signed 32-bit integer through 2214.
     */
    static int versionCodeOf(String version) {
        if (version == null) throw invalid();
        Matcher matcher = VERSION.matcher(version);
        if (!matcher.matches()) throw invalid();
        BigInteger year = new BigInteger(matcher.group(1));
        BigInteger month = new BigInteger(matcher.group(2));
        BigInteger sequence = new BigInteger(matcher.group(3));
        BigInteger beta = matcher.group(4) == null ? null : new BigInteger(matcher.group(4));
        if (year.compareTo(BigInteger.valueOf(MIN_YEAR)) < 0
            || year.compareTo(BigInteger.valueOf(MAX_YEAR)) > 0) throw invalid();
        if (month.signum() <= 0 || month.compareTo(BigInteger.valueOf(MAX_MONTH)) > 0) throw invalid();
        if (sequence.signum() < 0 || sequence.compareTo(BigInteger.valueOf(MAX_SEQUENCE)) > 0) throw invalid();
        if (beta != null && (beta.signum() <= 0 || beta.compareTo(BigInteger.valueOf(MAX_BETA)) > 0)) {
            throw invalid();
        }
        int patch = beta == null ? 99 : beta.intValue();
        long code = (year.longValue() - 2000L) * 10_000_000L
            + month.longValue() * 100_000L
            + sequence.longValue() * 100L
            + patch;
        if (code > Integer.MAX_VALUE) throw invalid();
        return (int) code;
    }

    String toJson() {
        return "{\"version\":\"" + version + "\"," +
            "\"versionCode\":" + versionCode + "," +
            "\"minSdk\":" + minSdk + "," +
            "\"apk\":\"" + apk + "\"," +
            "\"size\":" + size + "," +
            "\"sha256\":\"" + sha256 + "\"}";
    }

    static boolean isValidVersion(String value) {
        return value != null && VERSION.matcher(value).matches() && validRange(value);
    }

    /**
     * Parses a CDN channel pointer JSON object (`{"version": "<CalVer>", ...}`)
     * and returns the validated CalVer string, or null if malformed.
     */
    static String parseChannelPointerVersion(String source) {
        if (source == null) return null;
        try {
            java.util.Map<String, Object> object = JsonValues.parseObject(source);
            String candidate = JsonValues.string(object, "version");
            return isValidVersion(candidate) ? candidate : null;
        } catch (IllegalArgumentException ignored) {
            return null;
        }
    }

    /**
     * The greatest release version the GitHub releases feed names.
     *
     * <p>GitHub writes each entry's release tag in its official alternate
     * link. The title is an editable release name and an entry's content may
     * quote arbitrary HTML, so neither is ever read. Unreadable entries are
     * skipped.
     */
    static String newestVersion(String feed) {
        if (feed == null) return null;
        String newest = null;
        for (String entry : feed.split("<entry>")) {
            String linkElement = FEED_CONTENT.matcher(entry).replaceAll("");
            Matcher link = FEED_TAG_LINK.matcher(linkElement);
            if (!link.find()) continue;
            String tag = link.group(1);
            String candidate = tag.substring(1);
            if (!isValidVersion(candidate)) continue;
            if (newest == null || compareVersions(candidate, newest) > 0) newest = candidate;
        }
        return newest;
    }

    static boolean isPrerelease(String version) {
        Matcher matcher = VERSION.matcher(version);
        if (!matcher.matches()) throw invalid();
        return matcher.group(4) != null;
    }

    /** A strict SemVer comparison: Stable is above its own Beta; Beta numbers order. */
    static int compareVersions(String left, String right) {
        Matcher a = VERSION.matcher(left);
        Matcher b = VERSION.matcher(right);
        if (!a.matches() || !b.matches()) throw invalid();
        for (int part = 1; part <= 3; part++) {
            int comparison = Integer.compare(Integer.parseInt(a.group(part)), Integer.parseInt(b.group(part)));
            if (comparison != 0) return comparison;
        }
        boolean aBeta = a.group(4) != null;
        boolean bBeta = b.group(4) != null;
        if (aBeta != bBeta) return aBeta ? -1 : 1;
        if (!aBeta) return 0;
        return Integer.compare(Integer.parseInt(a.group(4)), Integer.parseInt(b.group(4)));
    }

    private static boolean validRange(String version) {
        try {
            versionCodeOf(version);
            return true;
        } catch (IllegalArgumentException invalidOrOutOfRange) {
            return false;
        }
    }

    private static IllegalArgumentException invalid() {
        return new IllegalArgumentException(INVALID);
    }

    /** A strict parser for the six-field manifest; it deliberately has no org.json dependency. */
}
