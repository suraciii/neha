package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.fail;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import org.junit.Test;

public final class BridgeHttpTest {

    private static final String SECRET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopq";
    private static final String COOKIE = "_neha_bridge_gate=" + SECRET + "; neha_host=tok_123";

    /** A socket whose bytes the test owns. */
    private static final class FakeSocket extends Socket {
        private final ByteArrayInputStream in;
        final ByteArrayOutputStream out = new ByteArrayOutputStream();

        FakeSocket(String response) {
            in = new ByteArrayInputStream(response.getBytes(StandardCharsets.ISO_8859_1));
        }

        @Override
        public void setSoTimeout(int timeout) {}

        @Override
        public InputStream getInputStream() {
            return in;
        }

        @Override
        public OutputStream getOutputStream() {
            return out;
        }
    }

    /** Serves canned answers and keeps the last request for inspection. */
    private static final class Opener implements BridgeHttp.Opener {
        final java.util.List<Integer> ports = new ArrayList<>();
        private final String response;
        FakeSocket last;

        Opener(String response) {
            this.response = response;
        }

        @Override
        public Socket open(int port, int timeoutMs) {
            ports.add(port);
            last = new FakeSocket(response);
            return last;
        }

        String request() {
            return new String(last.out.toByteArray(), StandardCharsets.ISO_8859_1);
        }
    }

    private static BridgeInfo bridge() {
        return BridgeInfo.of(
            "http://neha-peer-27loajpwfzhrnydt.localhost:54321",
            "_neha_bridge_gate=" + SECRET,
            "https://27loajpwfzhrnydt.p2p.neha.invalid"
        );
    }

    private static byte[] readAll(InputStream in) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[5];
        int read;
        while ((read = in.read(buffer)) >= 0) out.write(buffer, 0, read);
        return out.toByteArray();
    }

    @Test
    public void getDialsLoopbackButNamesTheExactHostAndCarriesTheCookies() throws IOException {
        Opener opener = new Opener(
            "HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\n"
                + "Content-Disposition: attachment; filename=\"a.pdf\"\r\nTransfer-Encoding: chunked\r\n\r\n"
                + "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"
        );
        BridgeHttp.Response response = BridgeHttp.get(
            bridge(),
            COOKIE,
            "/api/files/9?download=1",
            "Mozilla/5.0 (Android)",
            opener,
            1000
        );
        assertEquals(1, opener.ports.size());
        assertEquals(Integer.valueOf(54321), opener.ports.get(0));
        String request = opener.request();
        assertTrue(request, request.startsWith("GET /api/files/9?download=1 HTTP/1.1\r\n"));
        assertTrue(request, request.contains("Host: neha-peer-27loajpwfzhrnydt.localhost:54321\r\n"));
        assertTrue(request, request.contains("Cookie: " + COOKIE + "\r\n"));
        assertTrue(request, request.contains("User-Agent: Mozilla/5.0 (Android)\r\n"));
        assertTrue(request, request.contains("Accept: */*\r\n"));
        assertTrue(request, request.contains("Connection: close\r\n"));
        assertTrue(request, request.endsWith("\r\n\r\n"));
        assertFalse(request, request.contains("127.0.0.1"));

        assertTrue(response.ok());
        assertEquals(200, response.status);
        assertEquals("attachment; filename=\"a.pdf\"", response.header("Content-Disposition"));
        assertEquals("application/pdf", response.header("content-type"));
        assertNull(response.header("x-not-here"));
        assertEquals("hello world", new String(readAll(response.body()), StandardCharsets.UTF_8));
        assertEquals(-1, response.body().read());
        response.close();
    }

    @Test
    public void bodiesAreFramedByLengthChunksOrTheClosingConnection() throws IOException {
        String chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
            + "3;ext=1\r\nabc\r\n10\r\n0123456789abcdef\r\n0\r\nX-Trailer: 1\r\n\r\n";
        assertEquals("abc0123456789abcdef", bodyOf(chunked));
        // Chunk sizes are hexadecimal, and single-byte reads work too.
        assertEquals("0123456789ab", bodyOf(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nc\r\n0123456789ab\r\n0\r\n\r\n"));
        // A content length wins over whatever follows it.
        assertEquals("exactly", bodyOf("HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nexactly-trailing-garbage"));
        // Without either, the body ends when the connection closes.
        assertEquals("until closed", bodyOf("HTTP/1.1 200 OK\r\nX: y\r\n\r\nuntil closed"));
        assertEquals("", bodyOf("HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n"));
    }

    @Test
    public void jsonRequestsCarryTheLocalOriginBodyAndGate() throws IOException {
        Opener opener = new Opener("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        byte[] body = "{\"endpoint\":\"x\"}".getBytes(StandardCharsets.UTF_8);
        BridgeHttp.Response response = BridgeHttp.request(
            bridge(),
            COOKIE,
            "POST",
            "/api/push/subscriptions",
            DirectTargetTest.BRIDGE_URL,
            "application/json",
            body,
            null,
            opener,
            500
        );
        assertEquals(200, response.status);
        response.close();
        String request = opener.request();
        assertTrue(request, request.startsWith("POST /api/push/subscriptions HTTP/1.1\r\n"));
        assertTrue(request, request.contains("Origin: " + DirectTargetTest.BRIDGE_URL + "\r\n"));
        assertTrue(request, request.contains("Content-Type: application/json\r\n"));
        assertTrue(request, request.contains("Content-Length: " + body.length + "\r\n"));
        assertTrue(request, request.contains("Cookie: " + COOKIE + "\r\n"));
        assertTrue(request, request.endsWith("\r\n\r\n" + new String(body, StandardCharsets.UTF_8)));

        Opener crossOrigin = new Opener("");
        assertThrows(IOException.class, () -> BridgeHttp.request(
            bridge(), COOKIE, "POST", "/api/push", "https://evil.example", "application/json",
            body, null, crossOrigin, 500
        ));
        assertTrue(crossOrigin.ports.isEmpty());
    }

    @Test
    public void aRefusalIsReportedNotFollowed() throws IOException {
        Opener opener = new Opener("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
        BridgeHttp.Response response = BridgeHttp.get(bridge(), COOKIE, "/api/files/1", null, opener, 500);
        assertEquals(403, response.status);
        assertEquals("Forbidden", response.reason);
        assertFalse(response.ok());
        assertEquals("", new String(readAll(response.body()), StandardCharsets.ISO_8859_1));
        response.close();

        Opener redirect = new Opener(
            "HTTP/1.1 302 Found\r\nLocation: https://evil.example/x\r\nContent-Length: 0\r\n\r\n"
        );
        BridgeHttp.Response moved = BridgeHttp.get(bridge(), COOKIE, "/api/files/1", null, redirect, 500);
        assertEquals(302, moved.status);
        assertFalse(moved.ok());
        assertEquals("https://evil.example/x", moved.header("location"));
        assertEquals(1, redirect.ports.size());
        moved.close();
    }

    @Test
    public void smuggledTargetsAndHeadersNeverReachTheSocket() {
        Opener opener = new Opener("");
        String[] badTargets = {
            "//evil.example/x",
            "http://evil.example/x",
            "/a b",
            "/x#fragment",
            "/x\r\nInjected: yes",
            "/x\rCookie: _neha_bridge_gate=stolen",
            "",
            "relative",
        };
        for (String target : badTargets) {
            try {
                BridgeHttp.get(bridge(), COOKIE, target, null, opener, 500);
                fail(target);
            } catch (IOException expected) {
                // Refused before any socket was opened.
            }
        }
        assertThrows(IOException.class, () ->
            BridgeHttp.get(bridge(), "_neha_bridge_gate=x\r\nX: y", "/ok", null, opener, 500));
        assertThrows(IOException.class, () -> BridgeHttp.get(bridge(), COOKIE, "/ok", "Neha\r\nX: y", opener, 500));
        assertThrows(IOException.class, () -> BridgeHttp.get(null, COOKIE, "/ok", null, opener, 500));
        assertTrue(opener.ports.isEmpty());
    }

    @Test
    public void aNonBridgeAnswerIsRefused() throws IOException {
        Opener garbage = new Opener("garbage\r\n\r\n");
        assertThrows(IOException.class, () -> BridgeHttp.get(bridge(), COOKIE, "/ok", null, garbage, 500));
        Opener cut = new Opener("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nab");
        BridgeHttp.Response response = BridgeHttp.get(bridge(), COOKIE, "/ok", null, cut, 500);
        byte[] buffer = new byte[16];
        assertEquals(2, response.body().read(buffer));
        assertThrows(IOException.class, () -> response.body().read(buffer));
        response.close();
    }

    @Test
    public void validTargetAcceptsOnlyOriginForm() {
        assertEquals("/api/files/9?download=1&x=%20", BridgeHttp.validTarget("/api/files/9?download=1&x=%20"));
        assertNull(BridgeHttp.validTarget(null));
        assertNull(BridgeHttp.validTarget("/\u00a0"));
        StringBuilder longTarget = new StringBuilder("/");
        while (longTarget.length() <= BridgeHttp.MAX_TARGET_LENGTH) longTarget.append('a');
        assertNull(BridgeHttp.validTarget(longTarget.toString()));
    }

    private static String bodyOf(String response) throws IOException {
        BridgeHttp.Response parsed = BridgeHttp.get(bridge(), COOKIE, "/f", null, new Opener(response), 500);
        byte[] bytes = readAll(parsed.body());
        parsed.close();
        return new String(bytes, StandardCharsets.ISO_8859_1);
    }
}
