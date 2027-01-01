package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class UpdateManifestTest {

    private static final String SHA = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    @Test
    public void parsesTheCalverContractAndBuildsFixedOfficialUrls() {
        UpdateManifest manifest = UpdateManifest.parse(
            json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 8812544, SHA)
        );

        assertEquals("2026.12.1", manifest.version());
        assertEquals(261200199, manifest.versionCode());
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
    public void parsesABetaManifestAndOrdersItBelowItsStableRelease() {
        UpdateManifest beta = UpdateManifest.parse(
            json("2026.12.0-beta.2", 261200002, 24, "Neha-2026.12.0-beta.2-release.apk", 8812544, SHA)
        );

        assertEquals("2026.12.0-beta.2", beta.version());
        assertEquals(261200002, beta.versionCode());
        assertEquals("Neha-2026.12.0-beta.2-release.apk", beta.apk());
        assertEquals(
            "https://github.com/suraciii/neha/releases/download/v2026.12.0-beta.2/Neha-2026.12.0-beta.2-release.apk",
            beta.apkUrl()
        );
        assertEquals(
            "https://github.com/suraciii/neha/releases/tag/v2026.12.0-beta.2",
            UpdateManifest.releasePageUrl("2026.12.0-beta.2")
        );
        assertTrue(UpdateManifest.isPrerelease("2026.12.0-beta.2"));
        assertFalse(UpdateManifest.isPrerelease("2026.12.0"));

        assertTrue(UpdateManifest.compareVersions("2026.12.0-beta.1", "2026.12.0-beta.2") < 0);
        assertTrue(UpdateManifest.compareVersions("2026.12.0-beta.1", "2026.12.0") < 0);
        assertTrue(UpdateManifest.compareVersions("2026.12.0", "2026.12.0-beta.98") > 0);
        assertTrue(UpdateManifest.compareVersions("2027.1.0-beta.1", "2026.12.0") > 0);
        assertEquals(0, UpdateManifest.compareVersions("2026.12.0-beta.2", "2026.12.0-beta.2"));

        UpdateManifest stable = UpdateManifest.parse(
            json("2026.12.0", 261200099, 24, "Neha-2026.12.0-release.apk", 1, SHA)
        );
        assertTrue(stable.isNewerThan(261200002, "2026.12.0-beta.2"));
        assertFalse(beta.isNewerThan(261200099, "2026.12.0"));
        assertTrue(beta.isNewerThan(261199999, "2026.11.999"));
    }

    @Test
    public void parsesANightlyManifestAndBuildsItsFeedUrl() {
        String version = "0.0.412-ci.gfe3c569";
        UpdateManifest nightly = UpdateManifest.parseNightly(
            json(version, 412, 24, "Neha-0.0.412-ci.gfe3c569-release.apk", 8812544, SHA)
        );

        assertTrue(nightly.isNightly());
        assertEquals(412, nightly.nightlyRun());
        assertEquals(version, nightly.version());
        assertEquals(412, nightly.versionCode());
        assertEquals(24, nightly.minSdk());
        assertEquals("Neha-0.0.412-ci.gfe3c569-release.apk", nightly.apk());
        assertEquals(8812544L, nightly.size());
        assertEquals(SHA, nightly.sha256());
        assertEquals(
            "https://dl.neha.bot/nightly/Neha-0.0.412-ci.gfe3c569-release.apk",
            nightly.apkUrl("https://dl.neha.bot/nightly/")
        );
        assertEquals(
            "https://dl.neha.bot/nightly/Neha-0.0.412-ci.gfe3c569-release.apk",
            nightly.apkUrl("https://dl.neha.bot/nightly")
        );
        assertThrows(IllegalArgumentException.class, () -> nightly.apkUrl());
        assertThrows(IllegalArgumentException.class, () -> nightly.apkUrl(""));
        assertThrows(IllegalArgumentException.class, () -> nightly.apkUrl("   "));
        assertEquals(
            "https://github.com/suraciii/neha/commits/main",
            UpdateManifest.releasePageUrl(version)
        );
        assertEquals(
            "https://github.com/suraciii/neha/commits/main",
            UpdateManifest.changesUrl()
        );
        assertEquals(
            "https://github.com/suraciii/neha/blob/main/docs/install.md#release-channels",
            UpdateManifest.nightlyInstallUrl()
        );
        assertTrue(UpdateManifest.isNightlyVersion(version));
        assertFalse(UpdateManifest.isNightlyVersion("0.0.0-ci.gfe3c569"));
        assertFalse(UpdateManifest.isNightlyVersion("0.0.65536-ci.gfe3c569"));
        assertTrue(UpdateManifest.isApkName("Neha-0.0.412-ci.gfe3c569-release.apk"));
        assertEquals(
            version,
            UpdateManifest.versionInApkName("Neha-0.0.412-ci.gfe3c569-release.apk")
        );

        UpdateManifest restored = UpdateManifest.parse(nightly.toJson());
        assertTrue(restored.isNightly());
        assertEquals(version, restored.version());
        assertEquals(412, restored.versionCode());
        assertEquals(SHA, restored.sha256());
    }

    @Test
    public void rejectsMalformedNightlyManifests() {
        assertInvalid(json("0.0.0-ci.gfe3c569", 1, 24, "Neha-0.0.0-ci.gfe3c569-release.apk", 1, SHA));
        assertInvalid(json("0.0.0412-ci.gfe3c569", 412, 24, "Neha-0.0.0412-ci.gfe3c569-release.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.gFE3C569", 412, 24, "Neha-0.0.412-ci.gFE3C569-release.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.gfe3c56", 412, 24, "Neha-0.0.412-ci.gfe3c56-release.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.gfe3c5690", 412, 24, "Neha-0.0.412-ci.gfe3c5690-release.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.local", 1, 24, "Neha-0.0.412-ci.local-release.apk", 1, SHA));
        assertInvalid(json("0.0.412", 412, 24, "Neha-0.0.412-release.apk", 1, SHA));
        assertInvalid(json("0.0.65536-ci.gfe3c569", 65536, 24, "Neha-0.0.65536-ci.gfe3c569-release.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.gfe3c569", 411, 24, "Neha-0.0.412-ci.gfe3c569-release.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.gfe3c569", 413, 24, "Neha-0.0.412-ci.gfe3c569-release.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.gfe3c569", 412, 24, "Neha-0.0.413-ci.gfe3c569-release.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.gfe3c569", 412, 24, "Neha-0.0.412-ci.gfe3c569-debug.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.gfe3c569", 412, 24, "Neha-0.0.412-ci.gfe3c569.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.gfe3c569", 412, 24, "Neha-0.0.412-ci.g0123456-release.apk", 1, SHA));
        assertInvalid(json("0.0.412-ci.gfe3c569", 412, 24, "Neha-0.0.412-ci.gfe3c569-release.apk", 0, SHA));
        assertInvalid(
            json("0.0.412-ci.gfe3c569", 412, 24, "Neha-0.0.412-ci.gfe3c569-release.apk", 1, SHA)
                .replace("\"versionCode\":412", "\"versionCode\":412,\"extra\":true")
        );
    }

    @Test
    public void nightlyUpdatesAdvanceOnlyWithinTheNightlyTrack() {
        UpdateManifest next = UpdateManifest.parseNightly(
            json("0.0.413-ci.gabcdef0", 413, 24, "Neha-0.0.413-ci.gabcdef0-release.apk", 1, SHA)
        );
        assertTrue(next.isNewerThan(412, "0.0.412-ci.gfe3c569"));
        assertFalse(next.isNewerThan(413, "0.0.413-ci.gabcdef0"));

        UpdateManifest sameRunDifferentSha = UpdateManifest.parseNightly(
            json("0.0.412-ci.gabcdef0", 412, 24, "Neha-0.0.412-ci.gabcdef0-release.apk", 1, SHA)
        );
        assertFalse(sameRunDifferentSha.isNewerThan(412, "0.0.412-ci.gfe3c569"));

        UpdateManifest older = UpdateManifest.parseNightly(
            json("0.0.411-ci.gabcdef0", 411, 24, "Neha-0.0.411-ci.gabcdef0-release.apk", 1, SHA)
        );
        assertFalse(older.isNewerThan(412, "0.0.412-ci.gfe3c569"));

        assertFalse(next.isNewerThan(261200099, "2026.12.0"));
        assertFalse(next.isNewerThan(261200099, "2026.12.0-beta.1"));
        assertFalse(next.isNewerThan(0, "0.0.412-ci.gfe3c569"));
        assertFalse(next.isNewerThan(412, "0.0.412-ci.local"));
        assertFalse(next.isNewerThan(412, "0.0.0412-ci.gfe3c569"));

        UpdateManifest release = UpdateManifest.parseRelease(
            json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA)
        );
        assertFalse(release.isNewerThan(412, "0.0.412-ci.gfe3c569"));
    }

    @Test
    public void releaseAndNightlyParsersRejectEachOthersManifest() {
        String releaseJson = json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA);
        String nightlyJson = json(
            "0.0.412-ci.gfe3c569",
            412,
            24,
            "Neha-0.0.412-ci.gfe3c569-release.apk",
            1,
            SHA
        );
        assertFalse(UpdateManifest.parse(releaseJson).isNightly());
        assertTrue(UpdateManifest.parse(nightlyJson).isNightly());
        assertThrows(IllegalArgumentException.class, () -> UpdateManifest.parseRelease(nightlyJson));
        assertThrows(IllegalArgumentException.class, () -> UpdateManifest.parseNightly(releaseJson));
        assertInvalidCode("0.0.412-ci.gfe3c569");
    }

    @Test
    public void readsReleaseTagsFromTheFeedLinkNotTheEditableTitle() {
        // A real releases.atom entry names its tag in the alternate link; the
        // title is a release name an Admin can change to anything.
        String feed =
            "<feed xmlns=\"http://www.w3.org/2005/Atom\">"
                + "<entry>"
                + "<id>tag:github.com,2008:Repository/123/v2026.12.0-beta.2</id>"
                + "<link rel=\"alternate\" type=\"text/html\" "
                + "href=\"https://github.com/suraciii/neha/releases/tag/v2026.12.0-beta.2\"/>"
                + "<title>Neha 2026.12.0-beta.2</title>"
                + "</entry>"
                + "<entry>"
                + "<id>tag:github.com,2008:Repository/123/v2026.12.0</id>"
                + "<link rel=\"alternate\" type=\"text/html\" "
                + "href=\"https://github.com/suraciii/neha/releases/tag/v2026.12.0\"/>"
                + "<title>Preview build - do not use this name as a version</title>"
                + "</entry>"
                + "<entry>"
                + "<id>tag:github.com,2008:Repository/123/v2027.1.0-beta.1</id>"
                + "<link rel=\"alternate\" type=\"text/html\" "
                + "href=\"https://github.com/suraciii/neha/releases/tag/v2027.1.0-beta.1\"/>"
                + "<title>Some custom release title</title>"
                + "</entry>"
                + "</feed>";

        assertEquals("2027.1.0-beta.1", UpdateManifest.newestVersion(feed));
        // A Beta install's default preference is on, so this Beta is reachable.
        assertTrue(UpdatePolicy.receiveBeta(null, true));
    }

    @Test
    public void readsOnlyTheOfficialTagLinkAndIgnoresTitlesAndIds() {
        // The entry id names the tag too, but the distribution address is the
        // official link; a title is display text and is never a version.
        assertNull(
            UpdateManifest.newestVersion(
                "<entry><id>tag:github.com,2008:Repository/9/v2026.12.0-beta.5</id></entry>"
            )
        );
        assertNull(UpdateManifest.newestVersion("<entry><title>Neha 2027.1.0-beta.1</title></entry>"));
        assertNull(UpdateManifest.newestVersion(null));
    }

    @Test
    public void ignoresUnsupportedTagsAndContentAndThirdPartyLinks() {
        String feed =
            "<feed xmlns=\"http://www.w3.org/2005/Atom\">"
                + "<entry>"
                + "<link href=\"https://github.com/suraciii/neha/releases/tag/v2026.12.0\"/>"
                + "<content type=\"html\"><p>"
                + "<a href=\"https://github.com/suraciii/neha/releases/tag/v2027.1.0\">"
                + "a newer-looking third-party URL</a></p></content>"
                + "</entry>"
                + "<entry>"
                + "<link href=\"https://github.com/example/neha/releases/tag/v2027.1.0\"/>"
                + "<content type=\"html\"><p>quoted</p></content>"
                + "</entry>"
                + "<entry><link href=\"https://github.com/suraciii/neha/releases/tag/v2027.1.0-alpha.1\"/></entry>"
                + "<entry><link href=\"https://github.com/suraciii/neha/releases/tag/v2027.1.0-rc.1\"/></entry>"
                + "<entry><link href=\"https://github.com/suraciii/neha/releases/tag/v2027.1.0-beta.1x\"/></entry>"
                + "<entry><link href=\"https://github.com/suraciii/neha/releases/tag/v2026.12.0-beta.2\"/></entry>"
                + "</feed>";

        // Only the two official CalVer links count; the content URL, the
        // third-party repository, the alpha/rc tags, and the extra character
        // after the closing quote are all ignored.
        assertEquals("2026.12.0", UpdateManifest.newestVersion(feed));
    }

    @Test
    public void versionCodesFollowTheDualTrackFormulaAcrossItsBoundaries() {
        assertEquals(261200099, UpdateManifest.versionCodeOf("2026.12.0"));
        assertEquals(261200001, UpdateManifest.versionCodeOf("2026.12.0-beta.1"));
        assertEquals(261200098, UpdateManifest.versionCodeOf("2026.12.0-beta.98"));
        assertEquals(261200199, UpdateManifest.versionCodeOf("2026.12.1"));
        assertEquals(260100199, UpdateManifest.versionCodeOf("2026.1.1"));
        assertEquals(261299999, UpdateManifest.versionCodeOf("2026.12.999"));
        assertEquals(2141299999, UpdateManifest.versionCodeOf("2214.12.999"));
        assertTrue(UpdateManifest.versionCodeOf("2214.12.999") < Integer.MAX_VALUE);
        assertTrue(
            UpdateManifest.versionCodeOf("2026.12.0-beta.98")
                < UpdateManifest.versionCodeOf("2026.12.0")
        );

        assertInvalidCode("2025.12.1");
        assertInvalidCode("2215.12.1");
        assertInvalidCode("2026.0.1");
        assertInvalidCode("2026.13.1");
        assertInvalidCode("2026.12.1000");
        assertInvalidCode("2026.12.0-beta.0");
        assertInvalidCode("2026.12.0-beta.99");
        assertInvalidCode("2026.12.0-beta.01");
    }

    @Test
    public void rejectsManifestsOutsideTheCalverRange() {
        assertInvalid(json("2026.13.1", 261300099, 24, "Neha-2026.13.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.0-beta.99", 261200099, 24, "Neha-2026.12.0-beta.99-release.apk", 1, SHA));
        assertInvalid(json("2025.12.1", 251200199, 24, "Neha-2025.12.1-release.apk", 1, SHA));
        assertInvalid(json("2215.12.1", 261200199, 24, "Neha-2215.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.0.1", 260000199, 24, "Neha-2026.0.1-release.apk", 1, SHA));
    }

    @Test
    public void rejectsLeadingZerosInTheFormulaAndInAMatchingApkName() {
        assertInvalidCode("02026.12.1");
        assertInvalidCode("2026.012.1");
        assertInvalidCode("2026.12.01");
        assertInvalid(json("02026.12.1", 261200199, 24, "Neha-02026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.012.1", 261200199, 24, "Neha-2026.012.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.01", 261200199, 24, "Neha-2026.12.01-release.apk", 1, SHA));
    }

    @Test
    public void rejectsVersionsWithLeadingZerosOrExtraPartsEvenWhenTheCodeMatches() {
        assertInvalid(json("02026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.012.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.01", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12", 261200199, 24, "Neha-2026.12-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1.0", 261200199, 24, "Neha-2026.12.1.0-release.apk", 1, SHA));
        assertInvalid(json("v2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA));
    }

    @Test
    public void rejectsUnknownMissingDuplicateWronglyTypedAndTrailingJson() {
        String valid = json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 8812544, SHA);
        assertInvalid(valid.replace("\"versionCode\":261200199", "\"versionCode\":261200199,\"extra\":true"));
        assertInvalid(valid.replace("\"versionCode\":261200199,", ""));
        assertInvalid(valid.replace("\"version\":\"2026.12.1\"", "\"version\":\"2026.12.1\",\"version\":\"2026.12.1\""));
        assertInvalid(valid.replace("\"version\":\"2026.12.1\"", "\"version\":\"2026.12.1\",\"ver\\u0073ion\":\"2026.12.1\""));
        assertInvalid(valid.replace("\"versionCode\":261200199", "\"versionCode\":\"261200199\""));
        assertInvalid(valid.replace("\"size\":8812544", "\"size\":8812544.0"));
        assertInvalid(valid.replace("\"minSdk\":24", "\"minSdk\":null"));
        assertInvalid(valid + " {}");
        assertInvalid(valid.substring(0, valid.length() - 1) + ",}");
        assertInvalid("");
    }

    @Test
    public void rejectsVersionsAndApkNamesOutsideTheContract() {
        assertInvalid(json("2026.12.1", 261200199, 24, "Neha-2026.12.2-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 261200199, 24, "../Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 261200199, 24, "neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 261200199, 24, "Neha-2026.12.1.apk", 1, SHA));
        assertInvalid(json("2026.12.0-beta.2", 261200002, 24, "Neha-2026.12.0-release.apk", 1, SHA));
        assertInvalid(json("2026.12.0", 261200099, 24, "Neha-2026.12.0-beta.1-release.apk", 1, SHA));
    }

    @Test
    public void enforcesPositiveIntegerBoundsTheManifestCodeAndTheSizeCeiling() {
        assertInvalid(json("2026.12.1", 0, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 261200199, 0, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 2147483648L, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 261200198, 24, "Neha-2026.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1000", 261300099, 24, "Neha-2026.12.1000-release.apk", 1, SHA));
        assertInvalid(json("2215.12.1", 261200199, 24, "Neha-2215.12.1-release.apk", 1, SHA));
        assertInvalid(json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 0, SHA));
        assertInvalid(
            json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", UpdateManifest.MAX_APK_BYTES + 1, SHA)
        );
        assertEquals(
            UpdateManifest.MAX_APK_BYTES,
            UpdateManifest.parse(
                json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", UpdateManifest.MAX_APK_BYTES, SHA)
            ).size()
        );
    }

    @Test
    public void requiresLowercaseSha256AndRejectsMalformedNumbers() {
        assertInvalid(json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA.toUpperCase()));
        assertInvalid(json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA.substring(1)));
        assertInvalid(json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA + "0"));
        assertInvalid(
            json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA).replace("\"size\":1", "\"size\":01")
        );
        assertInvalid(
            json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA).replace("\"size\":1", "\"size\":1e2")
        );
    }

    @Test
    public void neverOffersADowngradeInEitherVersionDimension() {
        UpdateManifest manifest = UpdateManifest.parse(
            json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA)
        );
        assertTrue(manifest.isNewerThan(261199999, "2026.11.999"));
        assertFalse(manifest.isNewerThan(261200199, "2026.12.1"));
        assertFalse(manifest.isNewerThan(261200200, "2026.12.1"));
        assertFalse(manifest.isNewerThan(261199999, "2026.12.2"));
        assertFalse(manifest.isNewerThan(260000000, "not-a-version"));
        assertFalse(manifest.isNewerThan(260000000, "2026.12.01"));
        assertFalse(manifest.isNewerThan(0, "2026.12.1"));

        UpdateManifest nextMonth = UpdateManifest.parse(
            json("2027.1.1", 270100199, 24, "Neha-2027.1.1-release.apk", 1, SHA)
        );
        assertTrue(nextMonth.isNewerThan(261200199, "2026.12.1"));
    }

    @Test
    public void developmentAndNightlyNamesNeverCountAsOlderStableReleases() {
        UpdateManifest manifest = UpdateManifest.parse(
            json("2026.12.1", 261200199, 24, "Neha-2026.12.1-release.apk", 1, SHA)
        );
        assertFalse(manifest.isNewerThan(1, "0.0.0-dev"));
        assertFalse(manifest.isNewerThan(412, "0.0.412-ci.gfe3c569"));
        assertFalse(manifest.isNewerThan(10000, "0.1.0"));
        assertFalse(manifest.isNewerThan(261200099, "2025.12.1"));
    }

    @Test
    public void persistedManifestRoundTripsThroughTheSameStrictParser() {
        UpdateManifest manifest = UpdateManifest.parse(
            json("2026.12.0-beta.2", 261200002, 24, "Neha-2026.12.0-beta.2-release.apk", 8812544, SHA)
        );
        UpdateManifest restored = UpdateManifest.parse(manifest.toJson());
        assertEquals(manifest.version(), restored.version());
        assertEquals(manifest.versionCode(), restored.versionCode());
        assertEquals(manifest.minSdk(), restored.minSdk());
        assertEquals(manifest.apk(), restored.apk());
        assertEquals(manifest.size(), restored.size());
        assertEquals(manifest.sha256(), restored.sha256());
    }

    @Test
    public void buildsApkUrlUnderConfiguredReleaseBaseAndParsesChannelPointer() {
        UpdateManifest manifest = UpdateManifest.parse(
            json("2026.12.4", 261200499, 24, "Neha-2026.12.4-release.apk", 8812544, SHA)
        );
        assertEquals(
            "https://dl.example.com/releases/download/v2026.12.4/Neha-2026.12.4-release.apk",
            manifest.apkUrl("https://dl.example.com/releases/")
        );
        assertEquals(
            "2026.12.5-beta.1",
            UpdateManifest.parseChannelPointerVersion(
                "{\"schema_version\":1,\"channel\":\"beta\",\"version\":\"2026.12.5-beta.1\"}"
            )
        );
        assertNull(UpdateManifest.parseChannelPointerVersion("{\"version\":\"0.1.0\"}"));
        assertNull(UpdateManifest.parseChannelPointerVersion("not json"));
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
