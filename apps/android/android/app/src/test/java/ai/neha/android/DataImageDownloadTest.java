package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.util.Arrays;
import org.junit.Test;

public class DataImageDownloadTest {

    private static final byte[] PNG = new byte[] {
        (byte) 0x89, 'P', 'N', 'G', 0x0d, 0x0a, 0x1a, 0x0a,
        (byte) 0xfb, (byte) 0xff, (byte) 0xfe
    };
    private static final byte[] JPEG = new byte[] {
        (byte) 0xff, (byte) 0xd8, (byte) 0xff, (byte) 0xe0, 0x00, 0x10
    };
    private static final byte[] WEBP = new byte[] {
        'R', 'I', 'F', 'F', 0x10, 0x00, 0x00, 0x00, 'W', 'E', 'B', 'P'
    };

    private static String dataUrl(String mimeType, byte[] bytes) {
        return "data:" + mimeType + ";base64," + base64(bytes);
    }

    private static String base64(byte[] bytes) {
        char[] alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".toCharArray();
        StringBuilder out = new StringBuilder(((bytes.length + 2) / 3) * 4);
        for (int index = 0; index < bytes.length; index += 3) {
            int first = bytes[index] & 0xff;
            int second = index + 1 < bytes.length ? bytes[index + 1] & 0xff : 0;
            int third = index + 2 < bytes.length ? bytes[index + 2] & 0xff : 0;
            out.append(alphabet[first >> 2]);
            out.append(alphabet[((first & 0x03) << 4) | (second >> 4)]);
            out.append(index + 1 < bytes.length ? alphabet[((second & 0x0f) << 2) | (third >> 6)] : '=');
            out.append(index + 2 < bytes.length ? alphabet[third & 0x3f] : '=');
        }
        return out.toString();
    }

    @Test
    public void acceptsWhitelistedImagesAndBuildsTimestampFallbackNames() {
        DataImageDownload.Image png = DataImageDownload.decode(dataUrl("image/png", PNG));
        assertTrue(Arrays.equals(PNG, png.bytes));
        assertEquals("image/png", png.mimeType);
        assertEquals("png", png.extension);
        assertEquals("neha-image-1700000000000.png", png.fallbackName(1700000000000L));

        DataImageDownload.Image jpeg = DataImageDownload.decode(dataUrl("IMAGE/JPEG", JPEG));
        assertTrue(Arrays.equals(JPEG, jpeg.bytes));
        assertEquals("image/jpeg", jpeg.mimeType);
        assertEquals("jpg", jpeg.extension);
        assertEquals("neha-image-42.jpg", jpeg.fallbackName(42L));

        DataImageDownload.Image webp = DataImageDownload.decode(dataUrl("image/webp", WEBP));
        assertTrue(Arrays.equals(WEBP, webp.bytes));
        assertEquals("webp", webp.extension);
        assertEquals("neha-image-7.webp", webp.fallbackName(7L));
    }

    @Test
    public void enforcesTheVerifiedExtensionOnCallerFileNames() {
        DataImageDownload.Image png = DataImageDownload.decode(dataUrl("image/png", PNG));
        assertEquals("qr.png", png.fileNameFor("qr.png", 99L));
        assertEquals("QR.PNG", png.fileNameFor("QR.PNG", 99L));
        assertEquals("foo.png", png.fileNameFor("foo.txt", 99L));
        assertEquals("qrcode.png", png.fileNameFor("qrcode", 99L));
        assertEquals("neha-image-99.png", png.fileNameFor(null, 99L));
        assertEquals("neha-image-99.png", png.fileNameFor("", 99L));

        DataImageDownload.Image jpeg = DataImageDownload.decode(dataUrl("image/jpeg", JPEG));
        assertEquals("photo.jpeg", jpeg.fileNameFor("photo.jpeg", 42L));
        assertEquals("photo.jpg", jpeg.fileNameFor("photo.png", 42L));

        StringBuilder longStem = new StringBuilder();
        for (int index = 0; index < 200; index++) longStem.append('a');
        String capped = png.fileNameFor(longStem + ".txt", 1L);
        assertTrue(capped.endsWith(".png"));
        assertEquals(DownloadName.MAX_LENGTH, capped.length());

        StringBuilder emojiStem = new StringBuilder();
        for (int index = 0; index < DownloadName.MAX_LENGTH - 5; index++) emojiStem.append('a');
        emojiStem.append("\uD83D\uDE00");
        String cappedEmoji = png.fileNameFor(emojiStem.toString(), 1L);
        assertTrue(cappedEmoji.endsWith(".png"));
        assertEquals(DownloadName.MAX_LENGTH - 1, cappedEmoji.length());
        assertTrue(!Character.isHighSurrogate(cappedEmoji.charAt(cappedEmoji.length() - 5)));
    }

    @Test
    public void rejectsEverythingOutsideTheWhitelist() {
        for (String mimeType : new String[] {
            "image/svg+xml",
            "image/gif",
            "image/jpg",
            "text/html",
            "application/octet-stream",
            "application/vnd.android.package-archive"
        }) {
            assertThrows(
                IllegalArgumentException.class,
                () -> DataImageDownload.decode(dataUrl(mimeType, PNG))
            );
        }
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode(null));
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode(""));
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode("https://example.com/a.png"));
    }

    @Test
    public void requiresABase64MarkerAndPayload() {
        assertThrows(
            IllegalArgumentException.class,
            () -> DataImageDownload.decode("data:image/png,AAAA")
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> DataImageDownload.decode("data:image/png;base64")
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> DataImageDownload.decode("data:image/png;base64,")
        );
    }

    @Test
    public void recognizesNameMetadataWithoutChangingTheVerifiedImageExtension() {
        String named = "data:image/png;name=" + "qr%20code.apk" + ";base64," + base64(PNG);
        DataImageDownload.Image png = DataImageDownload.decode(named);
        assertEquals("png", png.extension);
        String candidate = ExportDownload.dataUrlName(named);
        assertEquals("qr code.apk", candidate);
        assertEquals("qr code.png", png.fileNameFor(candidate, 99L));

        String charset = "data:image/jpeg;charset=utf-8;base64," + base64(JPEG);
        DataImageDownload.Image jpeg = DataImageDownload.decode(charset);
        assertEquals("image/jpeg", jpeg.mimeType);
        assertTrue(Arrays.equals(JPEG, jpeg.bytes));
    }

    @Test
    public void requiresTheDecodedBytesToMatchTheDeclaredType() {
        assertThrows(
            IllegalArgumentException.class,
            () -> DataImageDownload.decode(dataUrl("image/png", JPEG))
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> DataImageDownload.decode(dataUrl("image/jpeg", PNG))
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> DataImageDownload.decode(dataUrl("image/webp", PNG))
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> DataImageDownload.decode(dataUrl("image/png", new byte[] { (byte) 0x89, 'P', 'N' }))
        );
        assertThrows(
            IllegalArgumentException.class,
            () -> DataImageDownload.decode(dataUrl("image/jpeg", new byte[] { (byte) 0xff, (byte) 0xd8 }))
        );
    }

    @Test
    public void rejectsMalformedBase64() {
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode("data:image/png;base64,AAA"));
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode("data:image/png;base64,AAA!"));
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode("data:image/png;base64,AA A"));
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode("data:image/png;base64,AA=A"));
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode("data:image/png;base64,A==="));
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode("data:image/png;base64,AA==AA=="));
    }

    @Test
    public void rejectsPayloadsOverTheEncodedCeilingBeforeDecoding() {
        char[] encoded = new char[DataImageDownload.MAX_ENCODED_CHARS + 4];
        Arrays.fill(encoded, 'A');
        String url = "data:image/png;base64," + new String(encoded);
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode(url));
    }

    @Test
    public void rejectsDecodedImagesOverTheCeilingBeforeAllocating() {
        char[] encoded = new char[DataImageDownload.MAX_ENCODED_CHARS];
        Arrays.fill(encoded, 'A');
        String url = "data:image/png;base64," + new String(encoded);
        assertThrows(IllegalArgumentException.class, () -> DataImageDownload.decode(url));
    }
}
