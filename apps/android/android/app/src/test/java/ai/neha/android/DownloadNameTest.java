package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class DownloadNameTest {

    @Test
    public void prefersFilenameStarOverFilename() {
        assertEquals(
            "中文报告.pdf",
            DownloadName.fromContentDisposition(
                "attachment; filename=\"fallback.pdf\"; filename*=UTF-8''%E4%B8%AD%E6%96%87%E6%8A%A5%E5%91%8A.pdf"
            )
        );
        assertEquals(
            "report.pdf",
            DownloadName.fromContentDisposition("inline; FILENAME*=utf-8''report.pdf")
        );
        assertEquals(
            "report.txt",
            DownloadName.fromContentDisposition(
                "ATTACHMENT; filename*=UTF-8'zh-CN'report.txt; filename=ignored.txt"
            )
        );
    }

    @Test
    public void fallsBackToQuotedOrTokenFilename() {
        assertEquals(
            "report.pdf",
            DownloadName.fromContentDisposition("attachment; filename=\"report.pdf\"")
        );
        assertEquals(
            "photo.png",
            DownloadName.fromContentDisposition("inline; filename=photo.png")
        );
        assertEquals(
            "a;b.txt",
            DownloadName.fromContentDisposition("attachment; filename=\"a;b.txt\"; size=12")
        );
    }

    @Test
    public void rejectsMalformedExtendedValuesWithoutUsingThem() {
        String fallback = "; filename=\"fallback.pdf\"";
        assertEquals(
            "fallback.pdf",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''bad%ZZname.pdf" + fallback)
        );
        assertEquals(
            "fallback.pdf",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''%E4%B8" + fallback)
        );
        assertEquals(
            "fallback.pdf",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''%FF.pdf" + fallback)
        );
        assertEquals(
            "fallback.pdf",
            DownloadName.fromContentDisposition("attachment; filename*=ISO-8859-1''caf%E9.pdf" + fallback)
        );
        assertEquals(
            "fallback.pdf",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''%2" + fallback)
        );
        assertNull(DownloadName.fromContentDisposition("attachment; filename*=UTF-8''bad%2"));
    }

    @Test
    public void ignoresUnterminatedParametersWithoutDiscardingResolvedNames() {
        assertEquals(
            "good.pdf",
            DownloadName.fromContentDisposition(
                "attachment; filename*=UTF-8''good.pdf; filename=\"unterminated"
            )
        );
        assertEquals(
            "good.pdf",
            DownloadName.fromContentDisposition(
                "attachment; filename=\"good.pdf\"; size=\"unterminated"
            )
        );
        assertNull(DownloadName.fromContentDisposition("attachment; filename=\"unterminated"));
    }

    @Test
    public void reducesToASafeBaseName() {
        assertEquals(
            "passwd",
            DownloadName.fromContentDisposition("attachment; filename=\"../../etc/passwd\"")
        );
        assertEquals(
            "passwd",
            DownloadName.fromContentDisposition(
                "attachment; filename*=UTF-8''..%2F..%2Fetc%2Fpasswd"
            )
        );
        assertEquals(
            "report.pdf",
            DownloadName.fromContentDisposition("attachment; filename=\"C:\\\\Users\\\\me\\\\report.pdf\"")
        );
        assertEquals(
            "hidden.txt",
            DownloadName.fromContentDisposition("attachment; filename=\".hidden.txt\"")
        );
        assertEquals(
            "a_b_c_.txt",
            DownloadName.fromContentDisposition("attachment; filename=\"a:b*c?.txt\"")
        );
        assertEquals(
            "a_b.txt",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''a%00b.txt")
        );
        assertEquals(
            "a_b.txt",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''a%C2%85b.txt")
        );
    }

    @Test
    public void replacesBidiAndInvisibleFormatCharacters() {
        assertEquals(
            "invoice_fdp.exe",
            DownloadName.fromContentDisposition(
                "attachment; filename*=UTF-8''invoice%E2%80%AEfdp.exe"
            )
        );
        assertEquals(
            "invoice_fdp.exe",
            DownloadName.fromContentDisposition("attachment; filename=\"invoice\u202efdp.exe\"")
        );
        assertEquals(
            "a_b.txt",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''a%E2%80%ADb.txt")
        );
        assertEquals(
            "a_b.txt",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''a%E2%80%8Bb.txt")
        );
        assertEquals(
            "a_b.txt",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''a%E2%80%8Cb.txt")
        );
        assertEquals(
            "a_b.txt",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''a%E2%80%8Db.txt")
        );
        assertEquals(
            "a_b.txt",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''a%EF%BB%BFb.txt")
        );
        assertEquals(
            "a_b.txt",
            DownloadName.fromContentDisposition("attachment; filename*=UTF-8''a%E2%80%A8b.txt")
        );
    }

    @Test
    public void rejectsEmptyDotNamesAndUnsupportedDispositions() {
        assertNull(DownloadName.fromContentDisposition(null));
        assertNull(DownloadName.fromContentDisposition(""));
        assertNull(DownloadName.fromContentDisposition("attachment"));
        assertNull(DownloadName.fromContentDisposition("attachment; filename=\"\""));
        assertNull(DownloadName.fromContentDisposition("attachment; filename=\".\""));
        assertNull(DownloadName.fromContentDisposition("attachment; filename=\"..\""));
        assertNull(DownloadName.fromContentDisposition("attachment; filename=\"/\""));
        assertNull(DownloadName.fromContentDisposition("form-data; filename=\"report.pdf\""));
        assertNull(DownloadName.fromContentDisposition("attachment; filename=\"unterminated"));
    }

    @Test
    public void directDownloadsUseTheHeaderThenASanitizedUrlAndType() {
        assertEquals(
            "server.pdf",
            DownloadName.forDirectDownload(
                "attachment; filename=\"server.pdf\"",
                "/api/files/url.txt?download=1",
                "txt"
            )
        );
        assertEquals(
            "report final.pdf",
            DownloadName.forDirectDownload(null, "/api/files/report%20final.pdf?download=1", "pdf")
        );
        assertEquals(
            "a+b.txt",
            DownloadName.forDirectDownload(null, "/api/files/a+b.txt", null)
        );
        assertEquals(
            "passwd",
            DownloadName.forDirectDownload(null, "/%2e%2e/%2e%2e/etc/passwd", null)
        );
        assertEquals("download", DownloadName.forDirectDownload(null, "/", null));
    }

    @Test
    public void truncatesLongNamesWhileKeepingTheExtension() {
        assertEquals(180, DownloadName.MAX_LENGTH);
        StringBuilder stem = new StringBuilder();
        for (int index = 0; index < 200; index++) stem.append('a');
        String truncated = DownloadName.fromContentDisposition(
            "attachment; filename=\"" + stem + ".pdf\""
        );
        assertEquals(180, truncated.length());
        assertTrue(truncated.endsWith(".pdf"));
        assertTrue(truncated.startsWith("aaaa"));

        String exact = stem.substring(0, 176) + ".txt";
        assertEquals(exact, DownloadName.fromContentDisposition("attachment; filename=\"" + exact + "\""));

        StringBuilder chinese = new StringBuilder();
        for (int index = 0; index < 200; index++) chinese.append('报');
        String shortened = DownloadName.fromContentDisposition(
            "attachment; filename*=UTF-8''" + percentEncode(chinese + ".png")
        );
        assertEquals(180, shortened.length());
        assertTrue(shortened.endsWith(".png"));
    }

    private static String percentEncode(String value) {
        byte[] bytes = value.getBytes(java.nio.charset.StandardCharsets.UTF_8);
        StringBuilder encoded = new StringBuilder(bytes.length * 3);
        for (byte element : bytes) {
            int unsigned = element & 0xff;
            if ((unsigned >= 'a' && unsigned <= 'z') || (unsigned >= 'A' && unsigned <= 'Z')
                || (unsigned >= '0' && unsigned <= '9') || unsigned == '-' || unsigned == '.'
                || unsigned == '_' || unsigned == '~') {
                encoded.append((char) unsigned);
            } else {
                encoded.append('%');
                String hex = Integer.toHexString(unsigned).toUpperCase(java.util.Locale.ROOT);
                if (hex.length() == 1) encoded.append('0');
                encoded.append(hex);
            }
        }
        return encoded.toString();
    }
}
