package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class UpdateManifestTest {

    private static final String SHA = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    @Test
    public void parsesTheContractAndBuildsFixedOfficialUrls() {
        UpdateManifest manifest = UpdateManifest.parse(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 8812544, SHA));

        assertEquals("0.2.1", manifest.version());
        assertEquals(20001, manifest.versionCode());
        assertEquals(24, manifest.minSdk());
        assertEquals("Neha-0.2.1-release.apk", manifest.apk());
        assertEquals(8812544L, manifest.size());
        assertEquals(SHA, manifest.sha256());
        assertTrue(manifest.isCompatibleWith(24));
        assertFalse(manifest.isCompatibleWith(23));
        assertEquals(
            "https://github.com/suraciii/neha/releases/download/v0.2.1/Neha-0.2.1-release.apk",
            manifest.apkUrl()
        );
        assertEquals("https://github.com/suraciii/neha/releases", UpdateManifest.releasesPageUrl());
        assertEquals("https://github.com/suraciii/neha/releases/tag/v0.2.1", UpdateManifest.releasePageUrl("0.2.1"));
        assertEquals(20001, UpdateManifest.versionCodeOf("0.2.1"));
        assertEquals(100000, UpdateManifest.versionCodeOf("0.10.0"));
    }

    @Test
    public void rejectsUnknownMissingDuplicateWronglyTypedAndTrailingJson() {
        String valid = json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 8812544, SHA);
        assertInvalid(valid.replace("\"versionCode\":20001", "\"versionCode\":20001,\"extra\":true"));
        assertInvalid(valid.replace("\"versionCode\":20001,", ""));
        assertInvalid(valid.replace("\"version\":\"0.2.1\"", "\"version\":\"0.2.1\",\"version\":\"0.2.1\""));
        assertInvalid(valid.replace("\"version\":\"0.2.1\"", "\"version\":\"0.2.1\",\"ver\\u0073ion\":\"0.2.1\""));
        assertInvalid(valid.replace("\"versionCode\":20001", "\"versionCode\":\"20001\""));
        assertInvalid(valid.replace("\"size\":8812544", "\"size\":8812544.0"));
        assertInvalid(valid.replace("\"minSdk\":24", "\"minSdk\":null"));
        assertInvalid(valid + " {}");
        assertInvalid(valid.substring(0, valid.length() - 1) + ",}");
        assertInvalid("");
    }

    @Test
    public void rejectsVersionsAndApkNamesOutsideTheWhitelist() {
        assertInvalid(json("0.2", 20001, 24, "Neha-0.2-release.apk", 1, SHA));
        assertInvalid(json("v0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 1, SHA));
        assertInvalid(json("0.2.1", 20001, 24, "Neha-0.2.2-release.apk", 1, SHA));
        assertInvalid(json("0.2.1", 20001, 24, "../Neha-0.2.1-release.apk", 1, SHA));
        assertInvalid(json("0.2.1", 20001, 24, "neha-0.2.1-release.apk", 1, SHA));
    }

    @Test
    public void enforcesPositiveIntegerBoundsAndTheSizeCeiling() {
        assertInvalid(json("0.2.1", 0, 24, "Neha-0.2.1-release.apk", 1, SHA));
        assertInvalid(json("0.2.1", 20001, 0, "Neha-0.2.1-release.apk", 1, SHA));
        assertInvalid(json("0.2.1", 2147483648L, 24, "Neha-0.2.1-release.apk", 1, SHA));
        assertInvalid(json("0.2.1", 20002, 24, "Neha-0.2.1-release.apk", 1, SHA));
        assertInvalid(json("0.1000.0", 10000000, 24, "Neha-0.1000.0-release.apk", 1, SHA));
        assertInvalid(json("0.0.10000", 10000, 24, "Neha-0.0.10000-release.apk", 1, SHA));
        assertInvalid(json("215.0.0", 2147483647L, 24, "Neha-215.0.0-release.apk", 1, SHA));
        assertInvalid(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 0, SHA));
        assertInvalid(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", UpdateManifest.MAX_APK_BYTES + 1, SHA));
        assertEquals(
            UpdateManifest.MAX_APK_BYTES,
            UpdateManifest.parse(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", UpdateManifest.MAX_APK_BYTES, SHA)).size()
        );
    }

    @Test
    public void requiresLowercaseSha256AndRejectsMalformedNumbers() {
        assertInvalid(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 1, SHA.toUpperCase()));
        assertInvalid(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 1, SHA.substring(1)));
        assertInvalid(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 1, SHA + "0"));
        assertInvalid(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 1, SHA).replace("\"size\":1", "\"size\":01"));
        assertInvalid(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 1, SHA).replace("\"size\":1", "\"size\":1e2"));
    }

    @Test
    public void neverOffersADowngradeInEitherVersionDimension() {
        UpdateManifest manifest = UpdateManifest.parse(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 1, SHA));
        assertTrue(manifest.isNewerThan(20000, "0.2.0"));
        assertFalse(manifest.isNewerThan(20001, "0.2.1"));
        assertFalse(manifest.isNewerThan(20002, "0.2.1"));
        assertFalse(manifest.isNewerThan(20000, "0.2.2"));
        assertFalse(manifest.isNewerThan(19999, "0.2.1"));
        assertFalse(manifest.isNewerThan(20000, "not-a-version"));
        assertFalse(manifest.isNewerThan(0, "0.1.0"));

        UpdateManifest nextMinor = UpdateManifest.parse(json("0.10.0", 100000, 24, "Neha-0.10.0-release.apk", 1, SHA));
        assertTrue(nextMinor.isNewerThan(20999, "0.9.9"));

        UpdateManifest upperMinor = UpdateManifest.parse(json("0.999.9999", 9999999, 24, "Neha-0.999.9999-release.apk", 1, SHA));
        assertEquals(9999999, upperMinor.versionCode());
    }

    @Test
    public void persistedManifestRoundTripsThroughTheSameStrictParser() {
        UpdateManifest manifest = UpdateManifest.parse(json("0.2.1", 20001, 24, "Neha-0.2.1-release.apk", 8812544, SHA));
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
}
