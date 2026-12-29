package ai.neha.android;

import java.util.Locale;

/**
 * The write-only voice call channel between the Space page and the shell.
 *
 * <p>The Space WebView has no Capacitor bridge and no privileged JavaScript
 * interface. For a live voice conversation the shell injects one write-only
 * {@code WebMessageListener} object, {@code window.nehaVoiceCall}, into the
 * active Space's exact origin only.
 * The page posts {@code {"event":"started"}} when a conversation opens and
 * {@code {"event":"ended"}} when it closes, and nothing else: every other
 * message is refused here before the shell acts on it. The shell never
 * replies through the object; it ends a conversation from the notification
 * by evaluating {@link #STOP_JS} in the page, which dispatches the
 * {@link #STOP_EVENT} the page listens for. The other half of this contract
 * is {@code ui/src/shared/lib/browser/androidVoiceCall.ts}; change both
 * together.
 *
 * <p>Plain Java so the boundary is unit-tested without Android.
 */
final class VoiceCallSignal {

    /** The JavaScript object the shell injects for the active Space. */
    static final String OBJECT_NAME = "nehaVoiceCall";

    /** The longest message the channel accepts; both valid messages are shorter. */
    static final int MAX_MESSAGE_CHARS = 64;

    /** The DOM event {@link #STOP_JS} dispatches to end the conversation. */
    static final String STOP_EVENT = "neha:voice-call-stop";

    /**
     * Evaluated by the shell when the User taps the notification's Hang up
     * action. It must never throw into the shell and never carry content.
     */
    static final String STOP_JS =
        "(function(){try{window.dispatchEvent(new CustomEvent(\"" +
        STOP_EVENT +
        "\"));}catch(e){}})()";

    enum Event {
        STARTED,
        ENDED
    }

    private VoiceCallSignal() {}

    /** The canonical message for {@code event}. */
    static String message(Event event) {
        return "{\"event\":\"" + event.name().toLowerCase(Locale.ROOT) + "\"}";
    }

    /**
     * Parses one page message, accepting exactly {@code {"event":"started"}}
     * or {@code {"event":"ended"}} with optional whitespace between tokens.
     *
     * @throws IllegalArgumentException when the message is not one of the two,
     *     carries any other field, or is longer than {@link #MAX_MESSAGE_CHARS}
     */
    static Event parse(String json) {
        if (json == null || json.length() > MAX_MESSAGE_CHARS) throw invalid();
        Scanner scanner = new Scanner(json);
        scanner.whitespace();
        scanner.expect('{');
        scanner.whitespace();
        scanner.expect('"');
        scanner.expect("event");
        scanner.expect('"');
        scanner.whitespace();
        scanner.expect(':');
        scanner.whitespace();
        scanner.expect('"');
        Event event = scanner.event();
        scanner.whitespace();
        scanner.expect('}');
        scanner.whitespace();
        if (!scanner.done()) throw invalid();
        return event;
    }

    private static IllegalArgumentException invalid() {
        return new IllegalArgumentException("Unsupported voice call signal.");
    }

    /** A cursor over one message that fails the whole parse on the first surprise. */
    private static final class Scanner {
        private final String text;
        private int index;

        Scanner(String text) {
            this.text = text;
        }

        void whitespace() {
            while (index < text.length() && isWhitespace(text.charAt(index))) index++;
        }

        boolean done() {
            return index == text.length();
        }

        void expect(char expected) {
            if (index >= text.length() || text.charAt(index) != expected) throw invalid();
            index++;
        }

        void expect(String expected) {
            if (!text.regionMatches(index, expected, 0, expected.length())) throw invalid();
            index += expected.length();
        }

        /** Reads an event name up to and including its closing quote. */
        Event event() {
            int start = index;
            while (index < text.length() && text.charAt(index) != '"') index++;
            if (index == text.length()) throw invalid();
            String name = text.substring(start, index);
            index++;
            if (name.equals("started")) return Event.STARTED;
            if (name.equals("ended")) return Event.ENDED;
            throw invalid();
        }

        private static boolean isWhitespace(char character) {
            return character == ' ' || character == '\t' || character == '\n' || character == '\r';
        }
    }
}
