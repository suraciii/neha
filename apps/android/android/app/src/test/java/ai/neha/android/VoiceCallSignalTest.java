package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class VoiceCallSignalTest {

    @Test
    public void parsesBothCanonicalMessages() {
        assertEquals(VoiceCallSignal.Event.STARTED, VoiceCallSignal.parse("{\"event\":\"started\"}"));
        assertEquals(VoiceCallSignal.Event.ENDED, VoiceCallSignal.parse("{\"event\":\"ended\"}"));
        for (VoiceCallSignal.Event event : VoiceCallSignal.Event.values()) {
            assertEquals(event, VoiceCallSignal.parse(VoiceCallSignal.message(event)));
            assertTrue(VoiceCallSignal.message(event).length() <= VoiceCallSignal.MAX_MESSAGE_CHARS);
        }
    }

    @Test
    public void toleratesWhitespaceAroundTokens() {
        assertEquals(
            VoiceCallSignal.Event.ENDED,
            VoiceCallSignal.parse(" { \"event\" : \t\"ended\"\n} ")
        );
    }

    @Test
    public void refusesEverythingElse() {
        String[] refused = {
            null,
            "",
            "{",
            "{}",
            "[]",
            "{\"event\":null}",
            "{\"event\":\"started\",\"event\":\"ended\"}",
            "{\"event\":\"Started\"}",
            "{\"event\":\"start\"}",
            "{\"event\":\"started \"+window.nehaVoiceCall}",
            "{\"event\":\"ended\",\"extra\":1}",
            "{\"other\":\"ended\",\"event\":\"ended\"}",
            "{\"event\":\"ended\"}{\"event\":\"started\"}",
            "{\"event\":\"ended\"",
            "event",
        };
        for (String message : refused) {
            assertThrows(IllegalArgumentException.class, () -> VoiceCallSignal.parse(message));
        }
    }

    @Test
    public void refusesAMessageOverTheLengthCapBeforeReadingIt() {
        StringBuilder padded = new StringBuilder("{\"event\":\"started\"}");
        while (padded.length() <= VoiceCallSignal.MAX_MESSAGE_CHARS) padded.append(' ');
        assertThrows(IllegalArgumentException.class, () -> VoiceCallSignal.parse(padded.toString()));
    }

    @Test
    public void theHangUpScriptDispatchesTheOneEventAndCannotThrow() {
        assertEquals("neha:voice-call-stop", VoiceCallSignal.STOP_EVENT);
        assertTrue(VoiceCallSignal.STOP_EVENT.startsWith("neha:"));
        assertTrue(VoiceCallSignal.STOP_JS.contains("new CustomEvent(\"" + VoiceCallSignal.STOP_EVENT + "\")"));
        assertTrue(VoiceCallSignal.STOP_JS.startsWith("(function(){try{"));
        assertTrue(VoiceCallSignal.STOP_JS.endsWith("}catch(e){}})()"));
    }

    @Test
    public void thePageObjectIsNamedOnce() {
        assertEquals("nehaVoiceCall", VoiceCallSignal.OBJECT_NAME);
    }
}
