package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class UserAgentTagTest {

    private static final String AGENT =
        "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36";

    @Test
    public void appendsTheTagAfterTheDefaultAgent() {
        assertEquals(
            AGENT + " NehaAndroid/2026.12.10",
            UserAgentTag.appendTag(AGENT, "2026.12.10")
        );
        assertEquals(AGENT + " NehaAndroid/0.0.0-dev", UserAgentTag.appendTag(AGENT, "0.0.0-dev"));
        assertEquals(AGENT + " NehaAndroid/v1_2.3-beta", UserAgentTag.appendTag(AGENT, "v1_2.3-beta"));
    }

    @Test
    public void stripsLineBreaksAndControlCharactersFromTheVersion() {
        assertEquals(
            AGENT + " NehaAndroid/1.2.3X-Injected1",
            UserAgentTag.appendTag(AGENT, "1.2.3\r\nX-Injected: 1")
        );
        assertEquals(AGENT + " NehaAndroid/1.2.3", UserAgentTag.appendTag(AGENT, "1.\u00002.\u007f3\u2028"));
        assertEquals(AGENT + " NehaAndroid/1.2beta", UserAgentTag.appendTag(AGENT, "1.2 beta\t中文"));
        assertEquals(AGENT + " NehaAndroid/1.2.3build5", UserAgentTag.appendTag(AGENT, "1.2.3/build 5"));
    }

    @Test
    public void missingOrUnusableVersionBecomesUnknown() {
        assertEquals(AGENT + " NehaAndroid/unknown", UserAgentTag.appendTag(AGENT, null));
        assertEquals(AGENT + " NehaAndroid/unknown", UserAgentTag.appendTag(AGENT, ""));
        assertEquals(AGENT + " NehaAndroid/unknown", UserAgentTag.appendTag(AGENT, " \r\n/"));
        assertEquals(AGENT + " NehaAndroid/unknown", UserAgentTag.appendTag(AGENT, "测试版本"));
    }

    @Test
    public void neverEmitsAControlCharacterOrLineBreak() {
        for (String agent : new String[] { AGENT, "Mozilla/5.0\r\nX-Injected: 1\u0000", "\u2028", "" }) {
            for (String raw : new String[] { "1.0", "1.0\r\nX: y", "\u001f\u009f", null }) {
                String result = UserAgentTag.appendTag(agent, raw);
                for (int index = 0; index < result.length(); index++) {
                    char character = result.charAt(index);
                    assertFalse("control character in " + result, Character.isISOControl(character));
                    assertTrue(character != '\u2028' && character != '\u2029');
                }
            }
        }
        assertEquals(
            "Mozilla/5.0X-Injected: 1 NehaAndroid/1.0",
            UserAgentTag.appendTag("Mozilla/5.0\r\nX-Injected: 1\u0000", "1.0")
        );
    }

    @Test
    public void isIdempotent() {
        String once = UserAgentTag.appendTag(AGENT, "2026.12.10");
        assertEquals(once, UserAgentTag.appendTag(once, "2026.12.10"));
        assertEquals(once, UserAgentTag.appendTag(once, "2099.1.0"));
    }

    @Test
    public void emptyAgentYieldsTheTagAlone() {
        assertEquals("NehaAndroid/1.0", UserAgentTag.appendTag(null, "1.0"));
        assertEquals("NehaAndroid/1.0", UserAgentTag.appendTag("", "1.0"));
        assertEquals("NehaAndroid/1.0", UserAgentTag.appendTag(" \r\n", "1.0"));
    }

    @Test
    public void truncatesAlongVersion() {
        StringBuilder raw = new StringBuilder();
        for (int index = 0; index < 40; index++) raw.append('a');
        assertEquals(32, UserAgentTag.MAX_VERSION_LENGTH);
        assertEquals(AGENT + " NehaAndroid/" + raw.substring(0, 32), UserAgentTag.appendTag(AGENT, raw + "-beta"));
        // Dropped characters do not count against the limit.
        assertEquals("NehaAndroid/1" + raw.substring(0, 31), UserAgentTag.appendTag(null, "1\r\n" + raw));
    }
}
