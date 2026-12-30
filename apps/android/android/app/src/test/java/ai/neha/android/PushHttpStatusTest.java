package ai.neha.android;

import static org.junit.Assert.assertEquals;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
import org.junit.Test;

/**
 * Regression coverage for the Push status-only request path used by
 * {@link PushHttpClient#httpJsonStatus}.
 *
 * <p>The subscription endpoint can answer 2xx before it finishes writing the
 * body. The shell must accept that status without waiting on the body; reading
 * the body here would time out and report a successful subscription as a
 * failure.
 */
public class PushHttpStatusTest {

    @Test
    public void aDelayedBodyDoesNotTurnAnAcceptedSubscriptionIntoFailure() throws Exception {
        try (ServerSocket server = new ServerSocket(0)) {
            Thread responder = new Thread(
                () -> respondWithHeadersThenHoldBody(server),
                "push-http-status-server"
            );
            responder.setDaemon(true);
            responder.start();
            int status = PushHttpStatus.sendJson(
                "POST",
                "http://127.0.0.1:" + server.getLocalPort() + "/api/push/subscriptions",
                "https://space.example.com",
                "neha_host=session",
                "{}",
                4000
            );
            assertEquals(200, status);
        }
    }

    private static void respondWithHeadersThenHoldBody(ServerSocket server) {
        try (Socket socket = server.accept()) {
            readRequest(socket.getInputStream());
            OutputStream out = socket.getOutputStream();
            out.write(
                (
                    "HTTP/1.1 200 OK\r\n" +
                    "Content-Type: application/json\r\n" +
                    "Content-Length: 2\r\n" +
                    "\r\n"
                ).getBytes(StandardCharsets.UTF_8)
            );
            out.flush();
            // Hold the connection open without writing the promised body: a
            // status-only caller returns 200 now, while one that reads the body
            // waits for its read timeout and reports -1.
            Thread.sleep(6000);
        } catch (IOException | InterruptedException ignored) {
            // The test closing the server socket ends the responder.
        }
    }

    private static void readRequest(InputStream input) throws IOException {
        BufferedReader reader = new BufferedReader(
            new InputStreamReader(input, StandardCharsets.UTF_8)
        );
        int contentLength = 0;
        String line;
        while ((line = reader.readLine()) != null && !line.isEmpty()) {
            if (line.toLowerCase(Locale.ROOT).startsWith("content-length:")) {
                contentLength = Integer.parseInt(
                    line.substring("content-length:".length()).trim()
                );
            }
        }
        for (int index = 0; index < contentLength; index++) {
            if (reader.read() == -1) break;
        }
    }
}
