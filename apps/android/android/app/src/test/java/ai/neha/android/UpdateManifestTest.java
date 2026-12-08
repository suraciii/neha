package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class UpdateManifestTest {

    private static final String SHA = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    @Test
    public void parsesTheCalverContractAndBuildsFixedOfficialUrls() {
        UpdateManifest manifest = UpdateManifest.parse(
            json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 8812544, SHA)
        );

        assertEquals("2026.12.1", manifest.version());
        assertEquals(202612001, manifest.versionCode());
        assertEquals(24, manifest.minSdk());
        assertEquals("Neha-2026.12.1-release.apk", manifest.apk());
        assertEquals(8812544L, manifest.size());
        assertEquals(SHA, manifest.sha256());
        assertTrue(manifest.isCompatibleWith(24));
        assertFalse(manifest.isCompatibleWith(23));
        assertEquals(
            "https://github.com/suraciii/neha/releases/download/v2026.12.1/Neha-2026.12.1-release.apk",
            manifest.apkUrl()
        );
        assertEquals("https://github.com/suraciii/neha/releases", UpdateManifest.releasesPageUrl());
        assertEquals(
            "https://github.com/suraciii/neha/releases/tag/v2026.12.1",
            UpdateManifest.releasePageUrl("2026.12.1")
        );
    }

    @Test
    public void versionCodesFollowTheCalverFormulaAcrossItsBoundaries() {
        assertEquals(202612001, UpdateManifest.versionCodeOf("2026.12.1"));
        assertEquals(202601001, UpdateManifest.versionCodeOf("2026.1.1"));
        assertEquals(202612999, UpdateManifest.versionCodeOf("2026.12.999"));
        assertEquals(2147412999, UpdateManifest.versionCodeOf("21474.12.999"));
        assertTrue(UpdateManifest.versionCodeOf("21474.12.999") < Integer.MAX_VALUE);

        assertInvalidCode("2025.12.1");
        assertInvalidCode("21475.12.1");
        assertInvalidCode("2026.0.1");
        assertInvalidCode("2026.13.1");
        assertInvalidCode("2026.12.0");
        assertInvalidCode("2026.12.1000");
    }

    @Test
    public void rejectsManifestsOutsideTheCalverRange() {
        assertInvalid(json("2026.13.1", 202613001, 24, "Neha-2026.13.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.0", 202612000, 24, "Neha-2026.12.0-release.apk", 1, SHA));
        assertInvalid(json("2025.12.1", 202512001, 24, "Neha-2025.12.1-release.apk", 1, SHA));
        assertInvalid(json("21475.12.1", 202612001, 24, "Neha-21475.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.0.1", 202600001, 24, "Neha-2026.0.1-release.apk", 1, SHA));
    }

    @Test
    public void rejectsLeadingZerosInTheFormulaAndInAMatchingApkName() {
        assertInvalidCode("02026.12.1");
        assertInvalidCode("2026.012.1");
        assertInvalidCode("2026.12.01");
        assertInvalid(json("02026.12.1", 202612001, 24, "Neha-02026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.012.1", 202612001, 24, "Neha-2026.012.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.01", 202612001, 24, "Neha-2026.12.01-release.apk", 1, SHA));
    }

    @Test
    public void rejectsVersionsWithLeadingZerosOrExtraPartsEvenWhenTheCodeMatches() {
        assertInvalid(json("02026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.012.1", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.01", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12", 202612001, 24, "Neha-2026.12-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1.0", 202612001, 24, "Neha-2026.12.1.0-release.apk", 1, SHA));
        assertInvalid(json("v2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA));
    }

    @Test
    public void rejectsUnknownMissingDuplicateWronglyTypedAndTrailingJson() {
        String valid = json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 8812544, SHA);
        assertInvalid(valid.replace("\"versionCode\":202612001", "\"versionCode\":202612001,\"extra\":true"));
        assertInvalid(valid.replace("\"versionCode\":202612001,", ""));
        assertInvalid(valid.replace("\"version\":\"2026.12.1\"", "\"version\":\"2026.12.1\",\"version\":\"2026.12.1\""));
        assertInvalid(valid.replace("\"version\":\"2026.12.1\"", "\"version\":\"2026.12.1\",\"ver\\u0073ion\":\"2026.12.1\""));
        assertInvalid(valid.replace("\"versionCode\":202612001", "\"versionCode\":\"202612001\""));
        assertInvalid(valid.replace("\"size\":8812544", "\"size\":8812544.0"));
        assertInvalid(valid.replace("\"minSdk\":24", "\"minSdk\":null"));
        assertInvalid(valid + " {}");
        assertInvalid(valid.substring(0, valid.length() - 1) + ",}");
        assertInvalid("");
    }

    @Test
    public void rejectsVersionsAndApkNamesOutsideTheContract() {
        assertInvalid(json("2026.12.1", 202612001, 24, "Neha-2026.12.2-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 202612001, 24, "../Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 202612001, 24, "neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 202612001, 24, "Neha-2026.12.1.apk", 1, SHA));
    }

    @Test
    public void enforcesPositiveIntegerBoundsTheManifestCodeAndTheSizeCeiling() {
        assertInvalid(json("2026.12.1", 0, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 202612001, 0, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 2147483648L, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 202612002, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1000", 202612000, 24, "Neha-2026.12.1000-release.apk", 1, SHA));
        assertInvalid(json("21475.12.1", 202612001, 24, "Neha-21475.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 0, SHA));
        assertInvalid(
            json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", UpdateManifest.MAX_APK_BYTES + 1, SHA)
        );
        assertEquals(
            UpdateManifest.MAX_APK_BYTES,
            UpdateManifest.parse(
                json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", UpdateManifest.MAX_APK_BYTES, SHA)
            ).size()
        );
    }

    @Test
    public void requiresLowercaseSha256AndRejectsMalformedNumbers() {
        assertInvalid(json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA.toUpperCase()));
        assertInvalid(json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA.substring(1)));
        assertInvalid(json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA + "0"));
        assertInvalid(
            json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA).replace("\"size\":1", "\"size\":01")
        );
        assertInvalid(
            json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA).replace("\"size\":1", "\"size\":1e2")
        );
    }

    @Test
    public void neverOffersADowngradeInEitherVersionDimension() {
        UpdateManifest manifest = UpdateManifest.parse(
            json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA)
        );
        assertTrue(manifest.isNewerThan(202611999, "2026.11.999"));
        assertFalse(manifest.isNewerThan(202612001, "2026.12.1"));
        assertFalse(manifest.isNewerThan(202612002, "2026.12.1"));
        assertFalse(manifest.isNewerThan(202611999, "2026.12.2"));
        assertFalse(manifest.isNewerThan(202600000, "not-a-version"));
        assertFalse(manifest.isNewerThan(202600000, "2026.12.01"));
        assertFalse(manifest.isNewerThan(0, "2026.12.1"));

        UpdateManifest nextMonth = UpdateManifest.parse(
            json("2027.1.1", 202701001, 24, "Neha-2027.1.1-release.apk", 1, SHA)
        );
        assertTrue(nextMonth.isNewerThan(202612001, "2026.12.1"));
    }

    @Test
    public void developmentAndNightlyNamesNeverCountAsOlderStableReleases() {
        UpdateManifest manifest = UpdateManifest.parse(
            json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 1, SHA)
        );
        assertFalse(manifest.isNewerThan(1, "0.0.0-dev"));
        assertFalse(manifest.isNewerThan(412, "0.0.412-ci.gfe3c569"));
        assertFalse(manifest.isNewerThan(10000, "0.1.0"));
        assertFalse(manifest.isNewerThan(202612000, "2025.12.1"));
    }

    @Test
    public void persistedManifestRoundTripsThroughTheSameStrictParser() {
        UpdateManifest manifest = UpdateManifest.parse(
            json("2026.12.1", 202612001, 24, "Neha-2026.12.1-release.apk", 8812544, SHA)
        );
        UpdateManifest restored = UpdateManifest.parse(manifest.toJson());
        assertEquals(manifest.version(), restored.version());
        assertEquals(manifest.versionCode(), restored.versionCode());
        assertEquals(manifest.minSdk(), restored.minSdk());
        assertEquals(manifest.apk(), restored.apk());
        assertEquals(manifest.size(), restored.size());
        assertEquals(manifest.sha256(), restored.sha256());
    }

    private static String json(String version, long versionCode, int minSdk, String apk, long size, String sha256) {
        return "{\"version\":\"" + version + "\"," +
            "\"versionCode\":" + versionCode + "," +
            "\"minSdk\":" + minSdk + "," +
            "\"apk\":\"" + apk + "\"," +
            "\"size\":" + size + "," +
            "\"sha256\":\"" + sha256 + "\"}";
    }

    private static void assertInvalid(String source) {
        assertThrows(IllegalArgumentException.class, () -> UpdateManifest.parse(source));
    }

    private static void assertInvalidCode(String version) {
        assertThrows(IllegalArgumentException.class, () -> UpdateManifest.versionCodeOf(version));
    }
}
