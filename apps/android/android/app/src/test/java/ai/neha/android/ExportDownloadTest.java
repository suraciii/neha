package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.net.URLEncoder;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Base64;
import java.util.Locale;
import org.junit.Test;

public class ExportDownloadTest {

    private static final byte[] PAYLOAD = new byte[] { 'a', 'b', 'c', 0, (byte) 0xff };

    private static String base64(byte[] bytes) {
        return Base64.getEncoder().encodeToString(bytes);
    }

    private static String encodeName(String name) throws Exception {
        return URLEncoder.encode(name, StandardCharsets.UTF_8.name()).replace("+", "%20");
    }

    @Test
    public void decodesEveryAllowlistedTypeWithItsOwnExtension() {
        String[] mimeTypes = new String[] {
            "text/html",
            "text/csv",
            "text/plain",
            "text/markdown",
            "application/json",
            "application/octet-stream"
        };
        String[] extensions = new String[] { "html", "csv", "txt", "md", "json", "neha-bot" };
        for (int index = 0; index < mimeTypes.length; index++) {
            String mimeType = mimeTypes[index];
            String extension = extensions[index];
            String name = "report." + extension;
            ExportDownload.Export export = ExportDownload.message(
                name,
                mimeType,
                base64(PAYLOAD),
                7L
            );
            assertEquals(name, export.fileName);
            assertEquals(mimeType, export.mimeType);
            assertTrue(Arrays.equals(PAYLOAD, export.bytes));
            assertEquals(extension, ExportDownload.extensionFor(mimeType));
            assertTrue(ExportDownload.isAllowedMimeType(mimeType));
        }
        assertEquals(
            "REPORT.HTML",
            ExportDownload.message("REPORT.HTML", " TEXT/HTML ", base64(PAYLOAD), 1L).fileName
        );
        assertEquals(
            "text/html",
            ExportDownload.message("REPORT.HTML", " TEXT/HTML ", base64(PAYLOAD), 1L).mimeType
        );
        assertEquals(
            "bot-template.neha-bot",
            ExportDownload.message(
                "bot-template.neha-bot",
                "application/octet-stream",
                base64(PAYLOAD),
                1L
            ).fileName
        );
    }

    @Test
    public void replacesMismatchedExtensionsAndSanitizesNames() {
        assertEquals(
            "notes.html",
            ExportDownload.message("notes.txt", "text/html", base64(PAYLOAD), 1L).fileName
        );
        assertEquals(
            "rates.csv",
            ExportDownload.message("rates.json", "text/csv", base64(PAYLOAD), 1L).fileName
        );
        assertEquals(
            "passwd.txt",
            ExportDownload.message("../../etc/passwd", "text/plain", base64(PAYLOAD), 1L).fileName
        );
        assertEquals(
            "hidden.txt",
            ExportDownload.message(".hidden.txt", "text/plain", base64(PAYLOAD), 1L).fileName
        );
        assertEquals(
            "a_b_.txt",
            ExportDownload.message("a:b?.txt", "text/plain", base64(PAYLOAD), 1L).fileName
        );
        assertEquals(
            "neha-export-123.html",
            ExportDownload.message("   ", "text/html", base64(PAYLOAD), 123L).fileName
        );
        assertEquals(
            "neha-export-124.csv",
            ExportDownload.message("", "text/csv", base64(PAYLOAD), 124L).fileName
        );
        assertEquals(
            "neha-export-125.md",
            ExportDownload.message("..", "text/markdown", base64(PAYLOAD), 125L).fileName
        );

        StringBuilder longStem = new StringBuilder();
        for (int index = 0; index < 300; index++) longStem.append('a');
        String capped = ExportDownload.message(
            longStem + ".apk",
            "text/html",
            base64(PAYLOAD),
            1L
        ).fileName;
        assertTrue(capped.endsWith(".html"));
        assertEquals(DownloadName.MAX_LENGTH, capped.length());
    }

    @Test
    public void neverLandsAScriptOrInstallerName() {
        String[] dangerous = new String[] {
            "run.apk",
            "run.apks",
            "run.xapk",
            "run.sh",
            "run.js",
            "run.mjs",
            "run.exe",
            "run.msi",
            "run.bat",
            "run.cmd",
            "run.py",
            "run.jar",
            "run.dex",
            "run.so"
        };
        String[] mimeTypes = new String[] {
            "text/html",
            "text/csv",
            "text/plain",
            "text/markdown",
            "application/json",
            "application/octet-stream"
        };
        for (String mimeType : mimeTypes) {
            String extension = ExportDownload.extensionFor(mimeType);
            for (String name : dangerous) {
                String saved = ExportDownload.message(
                    name,
                    mimeType,
                    base64(PAYLOAD),
                    1L
                ).fileName;
                String lower = saved.toLowerCase(Locale.ROOT);
                assertTrue(lower.endsWith("." + extension));
                assertFalse(lower.endsWith(".apk"));
                assertFalse(lower.endsWith(".sh"));
                assertFalse(lower.endsWith(".js"));
                assertFalse(lower.endsWith(".exe"));
            }
        }
    }

    @Test
    public void rejectsNonAllowlistedTypesAndMissingFields() {
        String payload = base64(PAYLOAD);
        for (String mimeType : new String[] {
            "application/vnd.android.package-archive",
            "application/x-sh",
            "application/javascript",
            "text/javascript",
            "image/png",
            "text/html;charset=utf-8",
            "",
            null
        }) {
            assertThrows(
                IllegalArgumentException.class,
                () -> ExportDownload.message("file.txt", mimeType, payload, 1L)
            );
        }
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.message(null, "text/plain", payload, 1L)
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.message("file.txt", null, payload, 1L)
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.message("file.txt", "text/plain", null, 1L)
        );
    }

    @Test
    public void rejectsMalformedBase64() {
        String[] malformed = new String[] {
            "AAA",
            "AAA!",
            "AA A",
            "AA=A",
            "A===",
            "AAAA====",
            "AA==AA==",
            "AAAAA",
            "===="
        };
        for (String payload : malformed) {
            assertThrows(
                IllegalArgumentException.class,
                () -> ExportDownload.message("file.txt", "text/plain", payload, 1L)
            );
        }
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.decodeDataUrl("data:text/plain;base64,AAA", null, 1L)
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.decodeDataUrl("data:text/plain;base64,AA A", null, 1L)
        );
    }

    @Test
    public void acceptsExactlyTwoMebibytesAndRefusesOneByteMore() {
        byte[] largest = new byte[ExportDownload.MAX_DECODED_BYTES];
        for (int index = 0; index < largest.length; index++) {
            largest[index] = (byte) (index * 31 + 7);
        }
        String encoded = base64(largest);
        assertEquals(ExportDownload.MAX_ENCODED_CHARS, encoded.length());
        ExportDownload.Export export = ExportDownload.message(
            "large.txt",
            "text/plain",
            encoded,
            1L
        );
        assertEquals(largest.length, export.bytes.length);
        assertTrue(Arrays.equals(largest, export.bytes));

        ExportDownload.Export link = ExportDownload.decodeDataUrl(
            "data:text/plain;name=large.txt;base64," + encoded,
            null,
            1L
        );
        assertTrue(Arrays.equals(largest, link.bytes));

        byte[] tooLarge = new byte[ExportDownload.MAX_DECODED_BYTES + 1];
        String tooEncoded = base64(tooLarge);
        assertTrue(tooEncoded.length() <= ExportDownload.MAX_ENCODED_CHARS);
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.message("large.txt", "text/plain", tooEncoded, 1L)
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.decodeDataUrl(
                "data:text/plain;base64," + tooEncoded,
                null,
                1L
            )
        );

        char[] overEncoded = new char[ExportDownload.MAX_ENCODED_CHARS + 4];
        Arrays.fill(overEncoded, 'A');
        String oversized = new String(overEncoded);
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.message("large.txt", "text/plain", oversized, 1L)
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.decodeDataUrl(
                "data:text/plain;base64," + oversized,
                null,
                1L
            )
        );
    }

    @Test
    public void decodesSmallDataLinksWithEncodedNames() throws Exception {
        String payload = base64(PAYLOAD);
        ExportDownload.Export named = ExportDownload.decodeDataUrl(
            "data:text/csv;name=" + encodeName("季度 报告.csv") + ";base64," + payload,
            "header.txt",
            5L
        );
        assertEquals("季度 报告.csv", named.fileName);
        assertEquals("text/csv", named.mimeType);
        assertTrue(Arrays.equals(PAYLOAD, named.bytes));

        assertEquals(
            "a+b.html",
            ExportDownload.decodeDataUrl(
                "data:text/html;name=a%2Bb.html;base64," + payload,
                null,
                1L
            ).fileName
        );
        assertEquals(
            "passwd.txt",
            ExportDownload.decodeDataUrl(
                "data:text/plain;name=" + encodeName("../../etc/passwd") + ";base64," + payload,
                null,
                1L
            ).fileName
        );
        assertEquals(
            "evil.html",
            ExportDownload.decodeDataUrl(
                "data:text/html;name=evil.apk;base64," + payload,
                null,
                1L
            ).fileName
        );
        assertEquals(
            "widget.html",
            ExportDownload.decodeDataUrl(
                "data:text/html;charset=utf-8;name=widget.html;base64," + payload,
                null,
                1L
            ).fileName
        );
        assertEquals(
            "bot.neha-bot",
            ExportDownload.decodeDataUrl(
                "data:application/octet-stream;name=bot.neha-bot;base64," + payload,
                null,
                1L
            ).fileName
        );
        assertEquals(
            "notes.txt",
            ExportDownload.decodeDataUrl(
                "data:text/plain;base64," + payload,
                "notes.txt",
                5L
            ).fileName
        );
        assertEquals(
            "neha-export-5.txt",
            ExportDownload.decodeDataUrl("data:text/plain;base64," + payload, null, 5L).fileName
        );
        ExportDownload.Export empty = ExportDownload.decodeDataUrl(
            "data:text/plain;name=empty.txt;base64,",
            null,
            5L
        );
        assertEquals("empty.txt", empty.fileName);
        assertEquals(0, empty.bytes.length);
    }

    @Test
    public void rejectsUnsafeOrMalformedDataLinks() {
        String payload = base64(PAYLOAD);
        for (String mimeType : new String[] {
            "image/png",
            "application/vnd.android.package-archive",
            "application/x-sh",
            "text/javascript",
            ""
        }) {
            assertThrows(
                IllegalArgumentException.class,
                () -> ExportDownload.decodeDataUrl(
                    "data:" + mimeType + ";base64," + payload,
                    null,
                    1L
                )
            );
        }
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.decodeDataUrl("data:text/plain," + payload, null, 1L)
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.decodeDataUrl("data:text/plain;name=x;base64", null, 1L)
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.decodeDataUrl("https://example.com/a.txt", null, 1L)
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> ExportDownload.decodeDataUrl(null, null, 1L)
        );
    }

    @Test
    public void readsDataUrlMetadataForImageRoutingAndNames() {
        assertEquals(
            "image/png",
            ExportDownload.dataUrlMimeType("DATA:IMAGE/PNG;name=qr.png;base64,AAAA")
        );
        assertEquals(
            "text/csv",
            ExportDownload.dataUrlMimeType("data:text/csv;charset=utf-8;base64,AAAA")
        );
        assertNull(ExportDownload.dataUrlMimeType("https://example.com/a"));
        assertNull(ExportDownload.dataUrlMimeType("data:;base64,AAAA"));
        assertNull(ExportDownload.dataUrlMimeType("data:text/plain"));
        assertEquals(
            "qr code.png",
            ExportDownload.dataUrlName("data:image/png;name=qr%20code.png;base64,AAAA")
        );
        assertEquals(
            "a+b.txt",
            ExportDownload.dataUrlName("data:text/plain;name=a%2Bb.txt;base64,AAAA")
        );
        assertNull(ExportDownload.dataUrlName("data:image/png;name=bad%ZZ.png;base64,AAAA"));
        assertNull(ExportDownload.dataUrlName("data:image/png;base64,AAAA"));
        assertNull(ExportDownload.dataUrlName("https://example.com/?name=x"));
    }
}
