package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.SecureRandom;
import java.security.interfaces.ECPublicKey;
import java.security.spec.ECGenParameterSpec;
import javax.crypto.Cipher;
import javax.crypto.KeyAgreement;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.SecretKeySpec;
import org.junit.Test;

public final class WebPushCryptoTest {

    // Real cross-language RFC 8291 aes128gcm vectors produced by Rust's
    // sad-web-push 0.12 (the exact encryptor crates/neha-space/src/push.rs uses).
    private static final String RUST_UA_P256DH =
        "BBFwKydBqOE4MUCnr67T0RBYbK7GZ01PG534NhsvVZixhKh4SLDfIwS0l4aJUIPSjmSTnvY0qq7YOIpveqQq8O8";
    private static final String RUST_UA_PRIV =
        "MEECAQAwEwYHKoZIzj0CAQYIKoZIzj0DAQcEJzAlAgEBBCDzxQ56GnJvTREN205z0T1_fZr1fyR5kD73YHJnGblEkQ";
    private static final String RUST_UA_AUTH = "dpX05jBZMmqOGB3hc_fZEg";
    private static final String RUST_VECTOR_APPROVAL =
        "y9x4ectWzB3ql8Uhl5dqrgAAEABBBMMn0eexHH145J_ckmpCTc0HX7gBQ5xbagDD6INx5jJruMlvUweHIE3pM95P7jFqzhNOPiA1xjHniwX7RRo-veX8TqtxCP-UJcGMb90RaZm4de7Il6zLS9NB1SmVWOf2Dqm8pyWAUMlNamJAhCw4EifODLw78O5pehaPh3RtXFGngBxo6UWej60b1CfNkTvwKKa_cGPXOePjDsm7mGC_EB2rYA";
    private static final String RUST_VECTOR_ZH_MENTION =
        "kWFZ1xKIgyWPSE3X4albDQAAEABBBIJT9Ql2fkj6q2EexaV5kQ3D1hVtzuL53JuxPs8rwmuqVrB4y96Y0UkQMowgK_MP69g1mivudMklQaC6TSYyUbL2Aa7sz9n4bLNb5u2TlJUJGAvHW9Xie-2MVpj--n9r1L8nB6E9JEfswx8ykOqHAQPhIxgUdebmSU6Dv10PW6kyk1jK1Dg9xxkE39VdD9GHxv4CQeX7cchJxWNfdEoVq-Wst-YtWODHFfo";

    @Test
    public void decryptsRealRustSadWebPushVectors() throws Exception {
        byte[] approvalBytes = WebPushCrypto.decrypt(
            WebPushCrypto.decodeBase64Url(RUST_VECTOR_APPROVAL),
            RUST_UA_PRIV,
            RUST_UA_P256DH,
            RUST_UA_AUTH
        );
        String approvalJson = new String(approvalBytes, StandardCharsets.UTF_8);
        assertEquals(
            "{\"kind\":\"approval\",\"title\":\"Scout\",\"url\":\"/chats/c1?card=a1\",\"tag\":\"approval:a1\"}",
            approvalJson
        );
        PushPayload approval = PushPayload.parse(approvalJson);
        assertNotNull(approval);
        assertEquals("Scout", approval.notificationTitle(false));
        assertEquals("Needs your approval.", approval.notificationBody(false));
        assertEquals("等待你的审批。", approval.notificationBody(true));

        byte[] mentionBytes = WebPushCrypto.decrypt(
            WebPushCrypto.decodeBase64Url(RUST_VECTOR_ZH_MENTION),
            RUST_UA_PRIV,
            RUST_UA_P256DH,
            RUST_UA_AUTH
        );
        String mentionJson = new String(mentionBytes, StandardCharsets.UTF_8);
        assertEquals(
            "{\"kind\":\"message\",\"title\":\"\u4ea7\u54c1\u7ec4\",\"url\":\"/groups/g1\",\"tag\":\"msg:1\",\"actor\":\"\u9648\u6f84\"}",
            mentionJson
        );
        PushPayload mention = PushPayload.parse(mentionJson);
        assertNotNull(mention);
        assertEquals("\u9648\u6f84 \u5728 \u4ea7\u54c1\u7ec4 \u63d0\u5230\u4e86\u4f60", mention.notificationBody(true));
    }

    @Test
    public void rejectsTamperedRustCiphertextTagSaltOrKey() {
        byte[] valid = WebPushCrypto.decodeBase64Url(RUST_VECTOR_APPROVAL);

        // Flip a ciphertext byte.
        byte[] tamperedBody = valid.clone();
        tamperedBody[tamperedBody.length - 20] ^= 0x01;
        assertThrows(
            GeneralSecurityException.class,
            () -> WebPushCrypto.decrypt(tamperedBody, RUST_UA_PRIV, RUST_UA_P256DH, RUST_UA_AUTH)
        );

        // Flip an auth tag byte.
        byte[] tamperedTag = valid.clone();
        tamperedTag[tamperedTag.length - 1] ^= (byte) 0x80;
        assertThrows(
            GeneralSecurityException.class,
            () -> WebPushCrypto.decrypt(tamperedTag, RUST_UA_PRIV, RUST_UA_P256DH, RUST_UA_AUTH)
        );

        // Flip a salt byte.
        byte[] tamperedSalt = valid.clone();
        tamperedSalt[0] ^= 0x04;
        assertThrows(
            GeneralSecurityException.class,
            () -> WebPushCrypto.decrypt(tamperedSalt, RUST_UA_PRIV, RUST_UA_P256DH, RUST_UA_AUTH)
        );

        // Wrong auth secret.
        assertThrows(
            GeneralSecurityException.class,
            () -> WebPushCrypto.decrypt(valid, RUST_UA_PRIV, RUST_UA_P256DH, "AAAAAAAAAAAAAAAAAAAAAA")
        );

        // Wrong receiver keypair.
        assertThrows(
            GeneralSecurityException.class,
            () -> {
                WebPushCrypto.KeyMaterial other = WebPushCrypto.generateKeys();
                WebPushCrypto.decrypt(valid, other.privateKey(), other.p256dh(), RUST_UA_AUTH);
            }
        );
    }

    @Test
    public void generatesValidP256KeysAndRoundTripsAes128Gcm() throws Exception {
        WebPushCrypto.KeyMaterial keys = WebPushCrypto.generateKeys();
        byte[] pub = WebPushCrypto.decodeBase64Url(keys.p256dh());
        byte[] auth = WebPushCrypto.decodeBase64Url(keys.auth());
        assertEquals(65, pub.length);
        assertEquals(0x04, pub[0] & 0xFF);
        assertEquals(16, auth.length);
        assertEquals(22, WebPushCrypto.randomToken().length());

        byte[] plaintext = "{\"kind\":\"finished\",\"title\":\"Research\",\"url\":\"/chats/42\"}".getBytes(
            StandardCharsets.UTF_8
        );
        byte[] encrypted = encryptAes128Gcm(plaintext, pub, auth, 12);
        byte[] recovered = WebPushCrypto.decrypt(encrypted, keys.privateKey(), keys.p256dh(), keys.auth());
        assertEquals(
            new String(plaintext, StandardCharsets.UTF_8),
            new String(recovered, StandardCharsets.UTF_8)
        );
    }

    @Test
    public void rejectsMalformedHeadersAndInvalidCurvePoint() throws Exception {
        WebPushCrypto.KeyMaterial keys = WebPushCrypto.generateKeys();
        assertThrows(
            GeneralSecurityException.class,
            () -> WebPushCrypto.decrypt(new byte[10], keys.privateKey(), keys.p256dh(), keys.auth())
        );

        byte[] valid = WebPushCrypto.decodeBase64Url(RUST_VECTOR_APPROVAL);
        // Invalid record size (< 18).
        byte[] badRs = valid.clone();
        badRs[16] = 0;
        badRs[17] = 0;
        badRs[18] = 0;
        badRs[19] = 10;
        assertThrows(
            GeneralSecurityException.class,
            () -> WebPushCrypto.decrypt(badRs, RUST_UA_PRIV, RUST_UA_P256DH, RUST_UA_AUTH)
        );

        // Invalid idlen (!= 65).
        byte[] badIdLen = valid.clone();
        badIdLen[20] = 32;
        assertThrows(
            GeneralSecurityException.class,
            () -> WebPushCrypto.decrypt(badIdLen, RUST_UA_PRIV, RUST_UA_P256DH, RUST_UA_AUTH)
        );

        // Off-curve sender public key (0x04 followed by all zeros).
        byte[] badPoint = valid.clone();
        badPoint[21] = 0x04;
        for (int i = 22; i < 86; i++) badPoint[i] = 0x00;
        assertThrows(
            GeneralSecurityException.class,
            () -> WebPushCrypto.decrypt(badPoint, RUST_UA_PRIV, RUST_UA_P256DH, RUST_UA_AUTH)
        );
    }

    @Test
    public void base64UrlAndSha256HelpersWork() {
        byte[] sample = new byte[] { 0, 1, 2, (byte) 0xFB, (byte) 0xFF, 42 };
        String encoded = WebPushCrypto.encodeBase64Url(sample);
        assertTrue(!encoded.contains("+") && !encoded.contains("/") && !encoded.contains("="));
        byte[] decoded = WebPushCrypto.decodeBase64Url(encoded);
        assertEquals(sample.length, decoded.length);
        for (int i = 0; i < sample.length; i++) {
            assertEquals(sample[i], decoded[i]);
        }
        assertEquals(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            WebPushCrypto.sha256Hex("")
        );
    }

    private static byte[] encryptAes128Gcm(
        byte[] plaintext,
        byte[] uaPublicSec1,
        byte[] authSecret,
        int zeroPadding
    ) throws Exception {
        SecureRandom random = new SecureRandom();
        KeyPairGenerator kpg = KeyPairGenerator.getInstance("EC");
        kpg.initialize(new ECGenParameterSpec("secp256r1"), random);
        KeyPair asPair = kpg.generateKeyPair();
        byte[] asPublicSec1 = WebPushCrypto.encodeUncompressedPublicKey((ECPublicKey) asPair.getPublic());
        ECPublicKey uaPublic = WebPushCrypto.decodeUncompressedPublicKey(uaPublicSec1);

        KeyAgreement ka = KeyAgreement.getInstance("ECDH");
        ka.init(asPair.getPrivate());
        ka.doPhase(uaPublic, true);
        byte[] shared = ka.generateSecret();

        byte[] salt = new byte[16];
        random.nextBytes(salt);

        byte[] prefix = "WebPush: info\0".getBytes(StandardCharsets.US_ASCII);
        byte[] keyInfo = new byte[prefix.length + 65 + 65];
        System.arraycopy(prefix, 0, keyInfo, 0, prefix.length);
        System.arraycopy(uaPublicSec1, 0, keyInfo, prefix.length, 65);
        System.arraycopy(asPublicSec1, 0, keyInfo, prefix.length + 65, 65);

        byte[] prkKey = WebPushCrypto.hkdfExtract(authSecret, shared);
        byte[] ikm = WebPushCrypto.hkdfExpand(prkKey, keyInfo, 32);
        byte[] prk = WebPushCrypto.hkdfExtract(salt, ikm);
        byte[] cek = WebPushCrypto.hkdfExpand(prk, "Content-Encoding: aes128gcm\0".getBytes(StandardCharsets.US_ASCII), 16);
        byte[] nonce = WebPushCrypto.hkdfExpand(prk, "Content-Encoding: nonce\0".getBytes(StandardCharsets.US_ASCII), 12);

        byte[] padded = new byte[plaintext.length + 1 + zeroPadding];
        System.arraycopy(plaintext, 0, padded, 0, plaintext.length);
        padded[plaintext.length] = 0x02;

        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, new SecretKeySpec(cek, "AES"), new GCMParameterSpec(128, nonce));
        byte[] ciphertext = cipher.doFinal(padded);

        byte[] out = new byte[16 + 4 + 1 + 65 + ciphertext.length];
        System.arraycopy(salt, 0, out, 0, 16);
        int rs = 4096;
        out[16] = (byte) (rs >>> 24);
        out[17] = (byte) (rs >>> 16);
        out[18] = (byte) (rs >>> 8);
        out[19] = (byte) rs;
        out[20] = 65;
        System.arraycopy(asPublicSec1, 0, out, 21, 65);
        System.arraycopy(ciphertext, 0, out, 86, ciphertext.length);
        return out;
    }
}
