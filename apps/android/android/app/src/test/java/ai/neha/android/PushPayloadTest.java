package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public final class PushPayloadTest {

    @Test
    public void parsesValidPayloadAndFormatsLocalizedCopy() {
        PushPayload approval = PushPayload.parse(
            "{\"kind\":\"approval\",\"title\":\"Scout\",\"url\":\"/chats/c1?card=a1\",\"tag\":\"approval:a1\"}"
        );
        assertNotNull(approval);
        assertEquals("approval", approval.kind());
        assertEquals("Scout", approval.title());
        assertEquals("/chats/c1?card=a1", approval.url());
        assertEquals("approval:a1", approval.tag());
        assertNull(approval.actor());

        assertEquals("Scout", approval.notificationTitle(false));
        assertEquals("Needs your approval.", approval.notificationBody(false));
        assertEquals("等待你的审批。", approval.notificationBody(true));
        assertEquals(
            "https://space.example.com/chats/c1?card=a1",
            approval.targetUrl("https://space.example.com")
        );
    }

    @Test
    public void formatsAllKnownNotificationKindsMatchingServiceWorker() {
        PushPayload finished = PushPayload.parse("{\"kind\":\"finished\",\"title\":\"Bot\"}");
        assertEquals("Finished a run.", finished.notificationBody(false));
        assertEquals("完成了一次运行。", finished.notificationBody(true));

        PushPayload failed = PushPayload.parse("{\"kind\":\"failed\",\"title\":\"Bot\"}");
        assertEquals("A run failed.", failed.notificationBody(false));
        assertEquals("运行失败。", failed.notificationBody(true));

        PushPayload credential = PushPayload.parse("{\"kind\":\"credential\",\"title\":\"Bot\"}");
        assertEquals("Waits for a credential.", credential.notificationBody(false));
        assertEquals("等待你提供凭证。", credential.notificationBody(true));

        PushPayload question = PushPayload.parse("{\"kind\":\"question\",\"title\":\"Bot\"}");
        assertEquals("Has a question for you.", question.notificationBody(false));
        assertEquals("有一个问题要问你。", question.notificationBody(true));

        PushPayload control = PushPayload.parse("{\"kind\":\"control_request\",\"title\":\"Bot\"}");
        assertEquals("Waiting for you to take control.", control.notificationBody(false));
        assertEquals("等待你控制屏幕。", control.notificationBody(true));

        PushPayload legacyControl = PushPayload.parse("{\"kind\":\"takeover\",\"title\":\"Bot\"}");
        assertEquals("Waiting for you to take control.", legacyControl.notificationBody(false));
        assertEquals("等待你控制屏幕。", legacyControl.notificationBody(true));

        PushPayload stopped = PushPayload.parse("{\"kind\":\"automation_stopped\",\"title\":\"Ignored\"}");
        assertEquals("Automation stopped", stopped.notificationTitle(false));
        assertEquals("自动化已停止", stopped.notificationTitle(true));
        assertEquals("An Automation you created stopped.", stopped.notificationBody(false));
        assertEquals("你创建的自动化已停止。", stopped.notificationBody(true));

        PushPayload update = PushPayload.parse(
            "{\"kind\":\"computer_update\",\"title\":\"A Computer needs an update\",\"url\":\"/settings/computers\",\"actor\":\"Studio Mac\"}"
        );
        assertEquals("Computer update", update.notificationTitle(false));
        assertEquals("电脑更新", update.notificationTitle(true));
        assertEquals("Studio Mac needs a Neha update.", update.notificationBody(false));
        assertEquals("Studio Mac 需要更新 Neha。", update.notificationBody(true));
        assertEquals(
            "https://space.example.com/settings/computers",
            update.targetUrl("https://space.example.com")
        );

        PushPayload updateWithoutActor = PushPayload.parse(
            "{\"kind\":\"computer_update\",\"title\":\"A Computer needs an update\",\"actor\":\"   \"}"
        );
        assertEquals("Computer update", updateWithoutActor.notificationTitle(false));
        assertEquals("A Computer needs an update.", updateWithoutActor.notificationBody(false));
        assertEquals("有一台电脑需要更新。", updateWithoutActor.notificationBody(true));

        PushPayload mention = PushPayload.parse(
            "{\"kind\":\"message\",\"title\":\"产品组\",\"url\":\"/groups/g1\",\"actor\":\"陈澄\"}"
        );
        assertEquals("产品组", mention.notificationTitle(true));
        assertEquals("陈澄 mentioned you in 产品组", mention.notificationBody(false));
        assertEquals("陈澄 在 产品组 提到了你", mention.notificationBody(true));

        PushPayload mentionNoActor = PushPayload.parse(
            "{\"kind\":\"message\",\"title\":\"Design\",\"actor\":\"   \"}"
        );
        assertEquals("Design", mentionNoActor.notificationBody(false));
        assertEquals("Design", mentionNoActor.notificationBody(true));

        PushPayload unknown = PushPayload.parse("{\"kind\":\"custom\",\"title\":\"\"}");
        assertEquals("Neha", unknown.notificationTitle(false));
        assertEquals("", unknown.notificationBody(false));
    }

    @Test
    public void rejectsExternalAndProtocolRelativeUrls() {
        assertNull(PushPayload.parseRelativeUrl(null));
        assertNull(PushPayload.parseRelativeUrl(""));
        assertNull(PushPayload.parseRelativeUrl("chats/1"));
        assertNull(PushPayload.parseRelativeUrl("https://evil.example.com/phish"));
        assertNull(PushPayload.parseRelativeUrl("http://evil.example.com/phish"));
        assertNull(PushPayload.parseRelativeUrl("//evil.example.com/phish"));
        assertNull(PushPayload.parseRelativeUrl("/\\evil.example.com"));
        assertNull(PushPayload.parseRelativeUrl("javascript:alert(1)"));
        assertNull(PushPayload.parseRelativeUrl("/chats/1\r\nX-Injected: 1"));
        assertNull(PushPayload.parseRelativeUrl("/__auth?code=secret"));
        assertNull(PushPayload.resolveTargetUrl("https://space.example.com", "https://evil.example.com"));
        assertNull(PushPayload.resolveTargetUrl("https://space.example.com", "//evil.example.com"));

        // Payload parsing degrades invalid URLs safely to "/" on the stored Space origin.
        PushPayload poisoned = PushPayload.parse(
            "{\"kind\":\"finished\",\"title\":\"Scout\",\"url\":\"https://evil.example.com/steal\"}"
        );
        assertNotNull(poisoned);
        assertEquals("/", poisoned.url());
        assertEquals("https://space.example.com/", poisoned.targetUrl("https://space.example.com"));

        PushPayload protoRelative = PushPayload.parse(
            "{\"kind\":\"finished\",\"title\":\"Scout\",\"url\":\"//evil.example.com/steal\"}"
        );
        assertNotNull(protoRelative);
        assertEquals("/", protoRelative.url());
    }

    @Test
    public void rejectsMalformedJsonAndToleratesExtraFields() {
        assertNull(PushPayload.parse(null));
        assertNull(PushPayload.parse(""));
        assertNull(PushPayload.parse("[]"));
        assertNull(PushPayload.parse("{\"kind\":\"finished\""));
        PushPayload withExtra = PushPayload.parse(
            "{\"kind\":\"finished\",\"title\":\"Scout\",\"extra\":{\"nested\":[1,true,null]},\"url\":\"/chats/1\"}"
        );
        assertNotNull(withExtra);
        assertEquals("/chats/1", withExtra.url());
    }

    @Test
    public void validatesPushEndpointsStrictly() {
        assertTrue(PushPayload.isValidPushEndpoint("https://ntfy.sh/up1234567890?up=1"));
        assertTrue(PushPayload.isValidPushEndpoint("https://push.example.com:8443/v1/notify"));
        assertFalse(PushPayload.isValidPushEndpoint(null));
        assertFalse(PushPayload.isValidPushEndpoint(""));
        assertFalse(PushPayload.isValidPushEndpoint("http://ntfy.sh/up123"));
        assertFalse(PushPayload.isValidPushEndpoint("https://user:pass@ntfy.sh/up123"));
        assertFalse(PushPayload.isValidPushEndpoint("https://localhost/push"));
        assertFalse(PushPayload.isValidPushEndpoint("https://127.0.0.1/push"));
        assertFalse(PushPayload.isValidPushEndpoint("https://10.0.0.1/push"));
        assertFalse(PushPayload.isValidPushEndpoint("https://192.168.1.5/push"));
        assertFalse(PushPayload.isValidPushEndpoint("https://169.254.169.254/latest/meta-data"));
        assertFalse(PushPayload.isValidPushEndpoint("https://[::1]/push"));
        assertFalse(PushPayload.isValidPushEndpoint("https://[fd00::1]/push"));
        assertFalse(PushPayload.isValidPushEndpoint(" https://ntfy.sh/up123"));

        StringBuilder tooLong = new StringBuilder("https://ntfy.sh/");
        for (int i = 0; i < 2050; i++) tooLong.append('a');
        assertFalse(PushPayload.isValidPushEndpoint(tooLong.toString()));
    }

    @Test
    public void parsesVapidKeyAndBuildsRequestBodies() throws Exception {
        WebPushCrypto.KeyMaterial keys = WebPushCrypto.generateKeys();
        String statusJson = "{\"key\":\"" + keys.p256dh() + "\",\"muted\":false}";
        assertEquals(keys.p256dh(), PushPayload.parseVapidKey(statusJson));
        assertNull(PushPayload.parseVapidKey("{\"key\":\"not-a-p256-key\"}"));
        assertNull(PushPayload.parseVapidKey("{\"muted\":false}"));

        String subBody = PushPayload.buildSubscribeBody(
            "https://ntfy.sh/up1?a=1&b=\"2\"",
            keys.p256dh(),
            keys.auth()
        );
        assertTrue(subBody.contains("\"endpoint\":\"https://ntfy.sh/up1?a=1&b=\\\"2\\\"\""));
        assertTrue(subBody.contains("\"p256dh\":\"" + keys.p256dh() + "\""));
        assertTrue(subBody.contains("\"auth\":\"" + keys.auth() + "\""));

        String unsubBody = PushPayload.buildUnsubscribeBody("https://ntfy.sh/up1");
        assertEquals("{\"endpoint\":\"https://ntfy.sh/up1\"}", unsubBody);

        assertEquals(
            PushPayload.notificationId("https://a.example.com", "approval:1"),
            PushPayload.notificationId("https://a.example.com", "approval:1")
        );
        assertTrue(PushPayload.notificationId("https://a.example.com", "approval:1") > 0);
    }
}
