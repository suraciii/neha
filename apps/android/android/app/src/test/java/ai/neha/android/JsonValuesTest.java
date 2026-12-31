package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import org.junit.Test;

public final class JsonValuesTest {

    @Test
    public void cursorReadsStringArraysBooleansAndNulls() {
        JsonValues empty = JsonValues.reader("  [  ] ");
        assertEquals(Collections.<String>emptyList(), empty.stringArray());
        empty.finish();

        JsonValues list = JsonValues.reader("[\"alpha\", \"beta\\nline\", \"\\u0041\"]");
        List<String> values = list.stringArray();
        list.finish();
        assertEquals(Arrays.asList("alpha", "beta\nline", "A"), values);

        JsonValues boolTrue = JsonValues.reader(" true ");
        assertTrue(boolTrue.booleanValue());
        boolTrue.finish();

        JsonValues boolFalse = JsonValues.reader("false");
        assertFalse(boolFalse.booleanValue());
        boolFalse.finish();

        JsonValues nullReader = JsonValues.reader(" null ");
        assertTrue(nullReader.consumeNull());
        assertFalse(nullReader.consumeNull());
        nullReader.finish();

        JsonValues nonNullReader = JsonValues.reader("\"x\"");
        assertFalse(nonNullReader.consumeNull());
        assertEquals("x", nonNullReader.string());
        nonNullReader.finish();
    }

    @Test
    public void cursorRejectsMalformedArraysBooleansEscapesAndExcessiveDepth() {
        assertThrows(IllegalArgumentException.class, () -> JsonValues.reader("[1]").stringArray());
        assertThrows(IllegalArgumentException.class, () -> JsonValues.reader("[\"a\",]").stringArray());
        assertThrows(IllegalArgumentException.class, () -> JsonValues.reader("null").booleanValue());
        assertThrows(IllegalArgumentException.class, () -> JsonValues.reader("1").booleanValue());
        assertThrows(IllegalArgumentException.class, () -> JsonValues.reader("\"\\u+001\"").string());
        assertThrows(IllegalArgumentException.class, () -> JsonValues.reader("\"\\u001\"").string());
        assertThrows(IllegalArgumentException.class, () -> JsonValues.reader("\"raw\nnewline\"").string());
        assertThrows(IllegalArgumentException.class, () -> {
            JsonValues reader = JsonValues.reader("\"ok\" trailing");
            reader.string();
            reader.finish();
        });

        StringBuilder nested = new StringBuilder();
        for (int i = 0; i < 18; i++) nested.append('[');
        nested.append('1');
        for (int i = 0; i < 18; i++) nested.append(']');
        assertThrows(IllegalArgumentException.class, () -> JsonValues.reader(nested.toString()).skipValue(0));
    }

    @Test
    public void quoteEscapesControlAndSpecialCharactersAndRoundTrips() {
        String sample = "a\"b\\c\b\f\n\r\t\u0000\u001f\u007f\u0085\u009f你好";
        StringBuilder out = new StringBuilder();
        JsonValues.quote(out, sample);
        String encoded = out.toString();
        assertTrue(encoded.contains("\\\""));
        assertTrue(encoded.contains("\\\\"));
        assertTrue(encoded.contains("\\u0000"));
        assertTrue(encoded.contains("\\u007f"));
        assertTrue(encoded.contains("\\u0085"));
        assertEquals(sample, JsonValues.parse(encoded));
    }

    @Test
    public void spaceListAndDeepLinkJsonErrorsStayWellDefined() {
        IllegalArgumentException spaceListError = assertThrows(
            IllegalArgumentException.class,
            () -> SpaceList.fromJson("{\"unknown\":1}")
        );
        assertEquals("The saved Space list is invalid.", spaceListError.getMessage());
        assertThrows(
            IllegalArgumentException.class,
            () -> SpaceList.fromJson("{\"origins\":[\"https://space.example.com\"],\"metadata\":{\"https://space.example.com\":{\"direct\":\"yes\"}}}")
        );

        SpaceList nullMetadata = SpaceList.fromJson(
            "{\"origins\":[\"https://space.example.com\"],\"active\":null,\"metadata\":null}"
        );
        assertEquals(Collections.singletonList("https://space.example.com"), nullMetadata.origins());
        assertNull(nullMetadata.activeOrigin());

        assertNull(DeepLink.parseRedeemResponseUrl("https://neha.example.com", "{\"url\":null}"));
        assertNull(DeepLink.parseRedeemResponseUrl("https://neha.example.com", "{\"url\":\"https://neha.example.com\"} trailing"));
        assertEquals(
            "https://neha.example.com/",
            DeepLink.parseRedeemResponseUrl(
                "https://neha.example.com",
                "{\"extra\":[1,true,false,null,{\"nested\":-3.5e+2}],\"url\":\"https:\\/\\/neha.example.com\"}"
            )
        );
        Map<String, Object> parsed = JsonValues.parseObject(DeepLink.buildRedeemRequestBody("abc\"def"));
        assertEquals("abc\"def", JsonValues.string(parsed, "code"));
    }
}
