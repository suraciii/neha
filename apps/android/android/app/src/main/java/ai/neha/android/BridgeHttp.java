package ai.neha.android;

import java.io.Closeable;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * One HTTP/1.1 GET through the local bridge, for the shell's own use.
 *
 * <p>Android's system DownloadManager cannot carry the bridge gate, and
 * Java's resolver does not send {@code *.localhost} to loopback the way the
 * WebView does. So the shell dials {@code 127.0.0.1:<port>} itself, states the
 * exact {@code Host} the bridge demands, and sends the gate and the paired
 * session only to that bridge. Redirects are not followed: a download that
 * moves elsewhere is refused instead of carrying its cookies along.
 *
 * <p>The socket comes from an {@link Opener} so a unit test can serve bytes
 * without a network.
 */
final class BridgeHttp {

    interface Opener {
        /** A socket connected to the bridge's loopback port. */
        Socket open(int port, int timeoutMs) throws IOException;
    }

    static final int MAX_TARGET_LENGTH = 8192;
    private static final int MAX_HEADER_LINES = 100;
    private static final int MAX_LINE_BYTES = 16 * 1024;
    private static final Opener LOOPBACK = (port, timeoutMs) -> {
        Socket socket = new Socket();
        try {
            socket.connect(new java.net.InetSocketAddress("127.0.0.1", port), timeoutMs);
            return socket;
        } catch (IOException | RuntimeException failed) {
            try {
                socket.close();
            } catch (IOException ignored) {
                // The connection failure is the one to report.
            }
            throw failed;
        }
    };

    private BridgeHttp() {}

    /** The production opener: the bridge always listens on loopback. */
    static Opener loopbackOpener() {
        return LOOPBACK;
    }

    /** A response head with a body stream framed by the server's headers. */
    static final class Response implements Closeable {
        final int status;
        final String reason;
        private final Map<String, List<String>> headers = new LinkedHashMap<>();
        private final InputStream body;
        private final Socket socket;

        private Response(int status, String reason, Socket socket, InputStream body) {
            this.status = status;
            this.reason = reason;
            this.socket = socket;
            this.body = body;
        }
        boolean ok() {
            return status >= 200 && status < 300;
        }

        /** The first value of a header, or null; names match without case. */
        String header(String name) {
            List<String> values = headers.get(name.toLowerCase(Locale.ROOT));
            return values == null || values.isEmpty() ? null : values.get(0);
        }

        InputStream body() {
            return body;
        }

        @Override
        public void close() throws IOException {
            try {
                body.close();
            } finally {
                socket.close();
            }
        }
    }

    /**
     * GETs {@code target}, an origin-form path and query under the bridge,
     * with {@code cookieHeader} as the Cookie header. Refuses a target or a
     * header value that could smuggle another line into the request.
     */
    static Response get(
        BridgeInfo bridge,
        String cookieHeader,
        String target,
        String userAgent,
        Opener opener,
        int timeoutMs
    ) throws IOException {
        return request(bridge, cookieHeader, "GET", target, null, null, null, userAgent, opener, timeoutMs);
    }

    /** Sends one bounded JSON request through the bridge, with the same gate as a download. */
    static Response request(
        BridgeInfo bridge,
        String cookieHeader,
        String method,
        String target,
        String origin,
        String contentType,
        byte[] body,
        String userAgent,
        Opener opener,
        int timeoutMs
    ) throws IOException {
        if (bridge == null || opener == null) throw new IOException("No bridge to send through.");
        String path = validTarget(target);
        if (path == null || !validMethod(method)) {
            throw new IOException("That request cannot be sent through the bridge.");
        }
        if (hasLineBreak(cookieHeader) || hasLineBreak(userAgent) || hasLineBreak(origin)
            || hasLineBreak(contentType)
            || (origin != null && !SpaceAddress.sameOrigin(bridge.url(), origin))) {
            throw new IOException("That request cannot be sent through the bridge.");
        }
        Socket socket = opener.open(bridge.port(), timeoutMs);
        boolean handedOver = false;
        try {
            socket.setSoTimeout(timeoutMs);
            OutputStream out = socket.getOutputStream();
            StringBuilder head = new StringBuilder(256);
            head.append(method).append(' ').append(path).append(" HTTP/1.1\r\n");
            head.append("Host: ").append(bridge.host()).append("\r\n");
            if (origin != null && !origin.isEmpty()) head.append("Origin: ").append(origin).append("\r\n");
            if (userAgent != null && !userAgent.isEmpty()) {
                head.append("User-Agent: ").append(userAgent).append("\r\n");
            }
            head.append("Accept: */*\r\n");
            if (contentType != null && !contentType.isEmpty()) {
                head.append("Content-Type: ").append(contentType).append("\r\n");
            }
            if (cookieHeader != null && !cookieHeader.isEmpty()) {
                head.append("Cookie: ").append(cookieHeader).append("\r\n");
            }
            if (body != null) head.append("Content-Length: ").append(body.length).append("\r\n");
            head.append("Connection: close\r\n\r\n");
            out.write(head.toString().getBytes(StandardCharsets.ISO_8859_1));
            if (body != null) out.write(body);
            out.flush();

            InputStream in = socket.getInputStream();
            String statusLine = readLine(in);
            if (statusLine == null || !statusLine.startsWith("HTTP/1.")) {
                throw new IOException("The bridge did not answer HTTP.");
            }
            String[] parts = statusLine.split(" ", 3);
            int status;
            try {
                status = Integer.parseInt(parts.length > 1 ? parts[1] : "");
            } catch (NumberFormatException notANumber) {
                throw new IOException("The bridge did not answer HTTP.");
            }
            String reason = parts.length > 2 ? parts[2] : "";
            Map<String, List<String>> headers = new LinkedHashMap<>();
            readHeaders(in, headers);
            Response response = new Response(status, reason, socket, framed(headers, in));
            response.headers.putAll(headers);
            handedOver = true;
            return response;
        } finally {
            if (!handedOver) {
                try {
                    socket.close();
                } catch (IOException ignored) {
                    // The failure that brought us here is the one to report.
                }
            }
        }
    }

    private static boolean validMethod(String method) {
        return "GET".equals(method) || "POST".equals(method) || "DELETE".equals(method);
    }

    static String validTarget(String target) {
        if (target == null || target.isEmpty() || target.length() > MAX_TARGET_LENGTH) return null;
        // Origin-form only: no absolute URL, no authority, no fragment, and
        // printable ASCII so the request line stays a valid HTTP/1.1 line.
        if (!target.startsWith("/") || target.startsWith("//")) return null;
        for (int index = 0; index < target.length(); index++) {
            char current = target.charAt(index);
            if (current < 0x21 || current > 0x7e || current == '#') return null;
        }
        return target;
    }

    private static boolean hasLineBreak(String value) {
        return value != null && (value.indexOf('\r') >= 0 || value.indexOf('\n') >= 0);
    }

    private static void readHeaders(InputStream in, Map<String, List<String>> headers) throws IOException {
        for (int count = 0; count < MAX_HEADER_LINES; count++) {
            String line = readLine(in);
            if (line == null) throw new EOFException("The bridge closed the response head.");
            if (line.isEmpty()) return;
            int colon = line.indexOf(':');
            if (colon <= 0) continue;
            String name = line.substring(0, colon).trim().toLowerCase(Locale.ROOT);
            String value = line.substring(colon + 1).trim();
            List<String> values = headers.get(name);
            if (values == null) {
                values = new ArrayList<>();
                headers.put(name, values);
            }
            values.add(value);
        }
        throw new IOException("The bridge sent too many headers.");
    }

    private static InputStream framed(Map<String, List<String>> headers, InputStream in) {
        List<String> encoding = headers.get("transfer-encoding");
        if (encoding != null && !encoding.isEmpty()
            && encoding.get(encoding.size() - 1).toLowerCase(Locale.ROOT).contains("chunked")) {
            return new ChunkedInputStream(in);
        }
        List<String> lengths = headers.get("content-length");
        if (lengths != null && !lengths.isEmpty()) {
            try {
                long length = Long.parseLong(lengths.get(0).trim());
                if (length >= 0) return new FixedLengthInputStream(in, length);
            } catch (NumberFormatException ignored) {
                // A damaged length falls through to the close-delimited body.
            }
        }
        return in;
    }

    /** Reads one header line, without its CRLF; null at a clean EOF. */
    private static String readLine(InputStream in) throws IOException {
        StringBuilder line = new StringBuilder(80);
        int previous = -1;
        while (true) {
            int current = in.read();
            if (current < 0) {
                if (previous < 0 && line.length() == 0) return null;
                throw new EOFException("The bridge closed mid-line.");
            }
            if (current == '\n') {
                if (previous == '\r' && line.length() > 0) line.setLength(line.length() - 1);
                return line.toString();
            }
            if (line.length() >= MAX_LINE_BYTES) throw new IOException("The bridge sent an oversized line.");
            line.append((char) current);
            previous = current;
        }
    }

    private static final class FixedLengthInputStream extends InputStream {
        private final InputStream in;
        private long remaining;

        FixedLengthInputStream(InputStream in, long length) {
            this.in = in;
            this.remaining = length;
        }

        @Override
        public int read() throws IOException {
            if (remaining <= 0) return -1;
            int value = in.read();
            if (value < 0) throw new EOFException("The bridge closed before the body ended.");
            remaining--;
            return value;
        }

        @Override
        public int read(byte[] buffer, int offset, int length) throws IOException {
            if (length == 0) return 0;
            if (remaining <= 0) return -1;
            int read = in.read(buffer, offset, (int) Math.min(length, remaining));
            if (read < 0) throw new EOFException("The bridge closed before the body ended.");
            remaining -= read;
            return read;
        }

        @Override
        public void close() throws IOException {
            in.close();
        }
    }

    private static final class ChunkedInputStream extends InputStream {
        private final InputStream in;
        private long remaining;
        private boolean finished;

        ChunkedInputStream(InputStream in) {
            this.in = in;
        }

        @Override
        public int read() throws IOException {
            byte[] one = new byte[1];
            int read = read(one, 0, 1);
            return read < 0 ? -1 : one[0] & 0xff;
        }

        @Override
        public int read(byte[] buffer, int offset, int length) throws IOException {
            if (length == 0) return 0;
            if (finished) return -1;
            if (remaining == 0 && !nextChunk()) return -1;
            int read = in.read(buffer, offset, (int) Math.min(length, remaining));
            if (read < 0) throw new EOFException("The bridge closed mid-chunk.");
            remaining -= read;
            if (remaining == 0) skipCrLf();
            return read;
        }

        private boolean nextChunk() throws IOException {
            String size = readLine(in);
            if (size == null) throw new EOFException("The bridge closed before the next chunk.");
            int semicolon = size.indexOf(';');
            long parsed;
            try {
                parsed = Long.parseLong((semicolon >= 0 ? size.substring(0, semicolon) : size).trim(), 16);
            } catch (NumberFormatException notASize) {
                throw new IOException("The bridge sent an invalid chunk size.");
            }
            if (parsed < 0) throw new IOException("The bridge sent an invalid chunk size.");
            if (parsed == 0) {
                // Trailers end at an empty line; the body is complete after it.
                int trailers = 0;
                while (true) {
                    String trailer = readLine(in);
                    if (trailer == null) break;
                    if (trailer.isEmpty()) break;
                    if (++trailers > MAX_HEADER_LINES) {
                        throw new IOException("The bridge sent too many trailers.");
                    }
                }
                finished = true;
                return false;
            }
            remaining = parsed;
            return true;
        }

        private void skipCrLf() throws IOException {
            int first = in.read();
            if (first == '\n') return;
            if (first == '\r') {
                int second = in.read();
                if (second >= 0 && second != '\n') throw new IOException("The bridge sent a malformed chunk.");
                return;
            }
            if (first >= 0) throw new IOException("The bridge sent a malformed chunk.");
        }

        @Override
        public void close() throws IOException {
            in.close();
        }
    }
}
