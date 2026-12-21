package ai.neha.android;

import java.io.ByteArrayOutputStream;
import java.math.BigInteger;
import java.nio.charset.StandardCharsets;
import java.security.AlgorithmParameters;
import java.security.GeneralSecurityException;
import java.security.KeyFactory;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.MessageDigest;
import java.security.PrivateKey;
import java.security.PublicKey;
import java.security.SecureRandom;
import java.security.interfaces.ECPublicKey;
import java.security.spec.ECGenParameterSpec;
import java.security.spec.ECParameterSpec;
import java.security.spec.ECPoint;
import java.security.spec.ECPublicKeySpec;
import java.security.spec.PKCS8EncodedKeySpec;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.KeyAgreement;
import javax.crypto.Mac;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.SecretKeySpec;

/**
 * Pure Java 8 Web Push cryptography (RFC 8291 {@code aes128gcm} over P-256).
 *
 * <p>Deliberately avoids {@code java.util.Base64} (Android API 26+) so the
 * shell keeps API 24 compatibility and runs every crypto test under plain Java 8.
 */
final class WebPushCrypto {

    static final int P256_PUBLIC_KEY_BYTES = 65;
    static final int AUTH_SECRET_BYTES = 16;
    static final int SALT_BYTES = 16;
    static final int RECORD_SIZE_BYTES = 4;
    static final int MIN_RECORD_SIZE = 18;
    static final int GCM_TAG_BYTES = 16;
    static final int MAX_CIPHERTEXT_BYTES = 64 * 1024;

    private static final int P256_COORD_BYTES = 32;
    private static final byte[] WEBPUSH_INFO_PREFIX = "WebPush: info\0".getBytes(StandardCharsets.US_ASCII);
    private static final byte[] CEK_INFO = "Content-Encoding: aes128gcm\0".getBytes(StandardCharsets.US_ASCII);
    private static final byte[] NONCE_INFO = "Content-Encoding: nonce\0".getBytes(StandardCharsets.US_ASCII);

    // NIST P-256 curve parameters for explicit SEC1 point validation.
    private static final BigInteger P256_P = new BigInteger(
        "FFFFFFFF00000001000000000000000000000000FFFFFFFFFFFFFFFFFFFFFFFF",
        16
    );
    private static final BigInteger P256_A = new BigInteger(
        "FFFFFFFF00000001000000000000000000000000FFFFFFFFFFFFFFFFFFFFFFFC",
        16
    );
    private static final BigInteger P256_B = new BigInteger(
        "5AC635D8AA3A93E7B3EBBD55769886BC651D06B0CC53B0F63BCE3C3E27D2604B",
        16
    );

    private static final char[] BASE64URL_ALPHABET =
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_".toCharArray();
    private static final char[] HEX_ALPHABET = "0123456789abcdef".toCharArray();

    private WebPushCrypto() {}

    /** Serialized P-256 keypair and 16-byte authentication secret for one Space. */
    static final class KeyMaterial {
        private final String p256dh;
        private final String privateKey;
        private final String auth;

        KeyMaterial(String p256dh, String privateKey, String auth) {
            this.p256dh = p256dh;
            this.privateKey = privateKey;
            this.auth = auth;
        }

        /** Base64url-encoded 65-byte uncompressed SEC1 public key. */
        String p256dh() {
            return p256dh;
        }

        /** Base64url-encoded PKCS#8 EC private key. */
        String privateKey() {
            return privateKey;
        }

        /** Base64url-encoded 16-byte random authentication secret. */
        String auth() {
            return auth;
        }
    }

    /** Generates a fresh P-256 keypair and 16-byte authentication secret. */
    static KeyMaterial generateKeys() throws GeneralSecurityException {
        SecureRandom random = new SecureRandom();
        KeyPairGenerator generator = KeyPairGenerator.getInstance("EC");
        generator.initialize(new ECGenParameterSpec("secp256r1"), random);
        KeyPair pair = generator.generateKeyPair();
        byte[] pubSec1 = encodeUncompressedPublicKey((ECPublicKey) pair.getPublic());
        byte[] privPkcs8 = pair.getPrivate().getEncoded();
        byte[] auth = new byte[AUTH_SECRET_BYTES];
        random.nextBytes(auth);
        return new KeyMaterial(
            encodeBase64Url(pubSec1),
            encodeBase64Url(privPkcs8),
            encodeBase64Url(auth)
        );
    }

    /** Generates a 128-bit random URL-safe token for UnifiedPush registration. */
    static String randomToken() {
        byte[] bytes = new byte[16];
        new SecureRandom().nextBytes(bytes);
        return encodeBase64Url(bytes);
    }

    /** Computes a lowercase SHA-256 hex digest for cookie change detection. */
    static String sha256Hex(String value) {
        if (value == null) return "";
        try {
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            byte[] hash = digest.digest(value.getBytes(StandardCharsets.UTF_8));
            char[] out = new char[hash.length * 2];
            for (int i = 0; i < hash.length; i++) {
                int b = hash[i] & 0xFF;
                out[i * 2] = HEX_ALPHABET[b >>> 4];
                out[i * 2 + 1] = HEX_ALPHABET[b & 0x0F];
            }
            return new String(out);
        } catch (GeneralSecurityException impossible) {
            throw new IllegalStateException("SHA-256 unavailable", impossible);
        }
    }

    /** Decrypts an RFC 8291 {@code aes128gcm} Web Push message body. */
    static byte[] decrypt(
        byte[] body,
        String uaPrivateKeyPkcs8B64,
        String uaPublicKeySec1B64,
        String authSecretB64
    ) throws GeneralSecurityException {
        if (uaPrivateKeyPkcs8B64 == null || uaPublicKeySec1B64 == null || authSecretB64 == null) {
            throw new GeneralSecurityException("Missing Web Push key material.");
        }
        byte[] uaPrivateKeyPkcs8;
        byte[] uaPublicKeySec1;
        byte[] authSecret;
        try {
            uaPrivateKeyPkcs8 = decodeBase64Url(uaPrivateKeyPkcs8B64);
            uaPublicKeySec1 = decodeBase64Url(uaPublicKeySec1B64);
            authSecret = decodeBase64Url(authSecretB64);
        } catch (IllegalArgumentException invalid) {
            throw new GeneralSecurityException("Malformed Web Push key material.", invalid);
        }
        return decrypt(body, uaPrivateKeyPkcs8, uaPublicKeySec1, authSecret);
    }

    /** Decrypts an RFC 8291 {@code aes128gcm} message using raw key bytes. */
    static byte[] decrypt(
        byte[] body,
        byte[] uaPrivateKeyPkcs8,
        byte[] uaPublicKeySec1,
        byte[] authSecret
    ) throws GeneralSecurityException {
        if (body == null || body.length > MAX_CIPHERTEXT_BYTES) {
            throw new GeneralSecurityException("Push payload missing or too large.");
        }
        if (uaPrivateKeyPkcs8 == null || uaPrivateKeyPkcs8.length == 0) {
            throw new GeneralSecurityException("Invalid private key.");
        }
        if (uaPublicKeySec1 == null || uaPublicKeySec1.length != P256_PUBLIC_KEY_BYTES || uaPublicKeySec1[0] != 0x04) {
            throw new GeneralSecurityException("Invalid receiver public key.");
        }
        if (authSecret == null || authSecret.length != AUTH_SECRET_BYTES) {
            throw new GeneralSecurityException("Invalid auth secret.");
        }

        int fixedHeader = SALT_BYTES + RECORD_SIZE_BYTES + 1;
        if (body.length < fixedHeader + P256_PUBLIC_KEY_BYTES + GCM_TAG_BYTES + 1) {
            throw new GeneralSecurityException("Truncated aes128gcm header.");
        }

        byte[] salt = Arrays.copyOfRange(body, 0, SALT_BYTES);
        long recordSize =
            ((long) (body[16] & 0xFF) << 24)
                | ((long) (body[17] & 0xFF) << 16)
                | ((long) (body[18] & 0xFF) << 8)
                | (body[19] & 0xFF);
        if (recordSize < MIN_RECORD_SIZE) {
            throw new GeneralSecurityException("Invalid aes128gcm record size.");
        }
        int idLen = body[20] & 0xFF;
        if (idLen != P256_PUBLIC_KEY_BYTES) {
            throw new GeneralSecurityException("Unexpected sender key length.");
        }
        int ciphertextOffset = fixedHeader + idLen;
        if (body.length < ciphertextOffset + GCM_TAG_BYTES + 1) {
            throw new GeneralSecurityException("Truncated aes128gcm ciphertext.");
        }
        byte[] asPublicSec1 = Arrays.copyOfRange(body, fixedHeader, ciphertextOffset);

        // ECDH shared secret between receiver private key and sender ephemeral public key.
        KeyFactory keyFactory = KeyFactory.getInstance("EC");
        PrivateKey uaPrivate = keyFactory.generatePrivate(new PKCS8EncodedKeySpec(uaPrivateKeyPkcs8));
        PublicKey asPublic = decodeUncompressedPublicKey(asPublicSec1);
        KeyAgreement agreement = KeyAgreement.getInstance("ECDH");
        agreement.init(uaPrivate);
        agreement.doPhase(asPublic, true);
        byte[] sharedSecret = agreement.generateSecret();
        if (sharedSecret.length != P256_COORD_BYTES) {
            throw new GeneralSecurityException("Unexpected ECDH secret length.");
        }

        // RFC 8291 key derivation:
        // PRK_key = HKDF-Extract(auth_secret, ecdh_secret)
        // key_info = "WebPush: info\0" || ua_public || as_public
        // IKM = HKDF-Expand(PRK_key, key_info, 32)
        byte[] prkKey = hkdfExtract(authSecret, sharedSecret);
        byte[] keyInfo = new byte[WEBPUSH_INFO_PREFIX.length + P256_PUBLIC_KEY_BYTES + P256_PUBLIC_KEY_BYTES];
        System.arraycopy(WEBPUSH_INFO_PREFIX, 0, keyInfo, 0, WEBPUSH_INFO_PREFIX.length);
        System.arraycopy(uaPublicKeySec1, 0, keyInfo, WEBPUSH_INFO_PREFIX.length, P256_PUBLIC_KEY_BYTES);
        System.arraycopy(
            asPublicSec1,
            0,
            keyInfo,
            WEBPUSH_INFO_PREFIX.length + P256_PUBLIC_KEY_BYTES,
            P256_PUBLIC_KEY_BYTES
        );
        byte[] ikm = hkdfExpand(prkKey, keyInfo, 32);

        // RFC 8188 content encryption key and base nonce:
        // PRK = HKDF-Extract(salt, IKM)
        // CEK = HKDF-Expand(PRK, "Content-Encoding: aes128gcm\0", 16)
        // NONCE = HKDF-Expand(PRK, "Content-Encoding: nonce\0", 12)
        byte[] prk = hkdfExtract(salt, ikm);
        byte[] cek = hkdfExpand(prk, CEK_INFO, 16);
        byte[] baseNonce = hkdfExpand(prk, NONCE_INFO, 12);

        SecretKeySpec aesKey = new SecretKeySpec(cek, "AES");
        ByteArrayOutputStream plaintext = new ByteArrayOutputStream();
        int pos = ciphertextOffset;
        long seq = 0;
        boolean sawFinal = false;

        while (pos < body.length) {
            if (sawFinal) {
                throw new GeneralSecurityException("Trailing bytes after final aes128gcm record.");
            }
            int remaining = body.length - pos;
            int chunkLen = (int) Math.min(remaining, recordSize);
            if (chunkLen < GCM_TAG_BYTES + 1) {
                throw new GeneralSecurityException("Truncated aes128gcm record.");
            }
            boolean isLast = (pos + chunkLen == body.length);
            byte[] nonce = xorSequence(baseNonce, seq);

            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.DECRYPT_MODE, aesKey, new GCMParameterSpec(GCM_TAG_BYTES * 8, nonce));
            byte[] decrypted = cipher.doFinal(body, pos, chunkLen);

            int end = decrypted.length - 1;
            while (end >= 0 && decrypted[end] == 0x00) {
                end--;
            }
            if (end < 0) {
                throw new GeneralSecurityException("Missing aes128gcm record delimiter.");
            }
            int delimiter = decrypted[end] & 0xFF;
            if (isLast) {
                if (delimiter != 0x02) {
                    throw new GeneralSecurityException("Invalid final aes128gcm delimiter.");
                }
                sawFinal = true;
            } else {
                if (delimiter != 0x01) {
                    throw new GeneralSecurityException("Invalid intermediate aes128gcm delimiter.");
                }
            }
            plaintext.write(decrypted, 0, end);
            pos += chunkLen;
            seq++;
        }

        if (!sawFinal) {
            throw new GeneralSecurityException("Missing final aes128gcm record.");
        }
        return plaintext.toByteArray();
    }

    static byte[] encodeUncompressedPublicKey(ECPublicKey publicKey) {
        ECPoint point = publicKey.getW();
        byte[] x = toFixedUnsignedBytes(point.getAffineX(), P256_COORD_BYTES);
        byte[] y = toFixedUnsignedBytes(point.getAffineY(), P256_COORD_BYTES);
        byte[] sec1 = new byte[P256_PUBLIC_KEY_BYTES];
        sec1[0] = 0x04;
        System.arraycopy(x, 0, sec1, 1, P256_COORD_BYTES);
        System.arraycopy(y, 0, sec1, 1 + P256_COORD_BYTES, P256_COORD_BYTES);
        return sec1;
    }

    static ECPublicKey decodeUncompressedPublicKey(byte[] sec1) throws GeneralSecurityException {
        if (sec1 == null || sec1.length != P256_PUBLIC_KEY_BYTES || sec1[0] != 0x04) {
            throw new GeneralSecurityException("Invalid uncompressed P-256 public key.");
        }
        BigInteger x = new BigInteger(1, Arrays.copyOfRange(sec1, 1, 1 + P256_COORD_BYTES));
        BigInteger y = new BigInteger(1, Arrays.copyOfRange(sec1, 1 + P256_COORD_BYTES, P256_PUBLIC_KEY_BYTES));
        if (x.signum() < 0 || x.compareTo(P256_P) >= 0 || y.signum() < 0 || y.compareTo(P256_P) >= 0) {
            throw new GeneralSecurityException("P-256 public key coordinate out of range.");
        }
        // Verify y^2 == x^3 + a*x + b (mod p) to reject invalid-curve points.
        BigInteger lhs = y.multiply(y).mod(P256_P);
        BigInteger rhs = x.multiply(x).mod(P256_P).multiply(x).add(P256_A.multiply(x)).add(P256_B).mod(P256_P);
        if (!lhs.equals(rhs)) {
            throw new GeneralSecurityException("P-256 public key point is not on secp256r1.");
        }
        AlgorithmParameters params = AlgorithmParameters.getInstance("EC");
        params.init(new ECGenParameterSpec("secp256r1"));
        ECParameterSpec ecSpec = params.getParameterSpec(ECParameterSpec.class);
        KeyFactory factory = KeyFactory.getInstance("EC");
        return (ECPublicKey) factory.generatePublic(new ECPublicKeySpec(new ECPoint(x, y), ecSpec));
    }

    static byte[] hkdfExtract(byte[] salt, byte[] ikm) throws GeneralSecurityException {
        Mac mac = Mac.getInstance("HmacSHA256");
        mac.init(new SecretKeySpec(salt, "HmacSHA256"));
        return mac.doFinal(ikm);
    }

    static byte[] hkdfExpand(byte[] prk, byte[] info, int length) throws GeneralSecurityException {
        if (length <= 0 || length > 32) {
            throw new IllegalArgumentException("Unsupported HKDF output length: " + length);
        }
        Mac mac = Mac.getInstance("HmacSHA256");
        mac.init(new SecretKeySpec(prk, "HmacSHA256"));
        mac.update(info);
        mac.update((byte) 0x01);
        byte[] block = mac.doFinal();
        return Arrays.copyOf(block, length);
    }

    private static byte[] xorSequence(byte[] baseNonce, long seq) {
        byte[] nonce = Arrays.copyOf(baseNonce, baseNonce.length);
        for (int i = 0; i < 6; i++) {
            int shift = (5 - i) * 8;
            nonce[6 + i] ^= (byte) ((seq >>> shift) & 0xFF);
        }
        return nonce;
    }

    private static byte[] toFixedUnsignedBytes(BigInteger value, int length) {
        byte[] raw = value.toByteArray();
        byte[] out = new byte[length];
        if (raw.length == length) {
            System.arraycopy(raw, 0, out, 0, length);
        } else if (raw.length == length + 1 && raw[0] == 0) {
            System.arraycopy(raw, 1, out, 0, length);
        } else if (raw.length < length) {
            System.arraycopy(raw, 0, out, length - raw.length, raw.length);
        } else {
            throw new IllegalArgumentException("Coordinate exceeds expected byte length.");
        }
        return out;
    }

    /** Encodes bytes as RFC 4648 base64url without padding (API 24+ safe). */
    static String encodeBase64Url(byte[] input) {
        if (input == null || input.length == 0) return "";
        StringBuilder out = new StringBuilder(((input.length + 2) / 3) * 4);
        int i = 0;
        while (i + 3 <= input.length) {
            int triple =
                ((input[i] & 0xFF) << 16)
                    | ((input[i + 1] & 0xFF) << 8)
                    | (input[i + 2] & 0xFF);
            out.append(BASE64URL_ALPHABET[(triple >>> 18) & 0x3F]);
            out.append(BASE64URL_ALPHABET[(triple >>> 12) & 0x3F]);
            out.append(BASE64URL_ALPHABET[(triple >>> 6) & 0x3F]);
            out.append(BASE64URL_ALPHABET[triple & 0x3F]);
            i += 3;
        }
        int remaining = input.length - i;
        if (remaining == 1) {
            int b0 = input[i] & 0xFF;
            out.append(BASE64URL_ALPHABET[b0 >>> 2]);
            out.append(BASE64URL_ALPHABET[(b0 << 4) & 0x3F]);
        } else if (remaining == 2) {
            int b0 = input[i] & 0xFF;
            int b1 = input[i + 1] & 0xFF;
            out.append(BASE64URL_ALPHABET[b0 >>> 2]);
            out.append(BASE64URL_ALPHABET[((b0 << 4) | (b1 >>> 4)) & 0x3F]);
            out.append(BASE64URL_ALPHABET[(b1 << 2) & 0x3F]);
        }
        return out.toString();
    }

    /** Decodes RFC 4648 base64url (with or without padding; API 24+ safe). */
    static byte[] decodeBase64Url(String input) {
        if (input == null) throw new IllegalArgumentException("Base64url input is null.");
        int end = input.length();
        while (end > 0 && input.charAt(end - 1) == '=') end--;
        if (end == 0) return new byte[0];
        int mod = end % 4;
        if (mod == 1) throw new IllegalArgumentException("Invalid base64url length.");
        int outLen = (end / 4) * 3 + (mod == 2 ? 1 : mod == 3 ? 2 : 0);
        byte[] out = new byte[outLen];
        int outPos = 0;
        int i = 0;
        while (i + 4 <= end) {
            int v0 = decodeSextet(input.charAt(i));
            int v1 = decodeSextet(input.charAt(i + 1));
            int v2 = decodeSextet(input.charAt(i + 2));
            int v3 = decodeSextet(input.charAt(i + 3));
            if (v0 < 0 || v1 < 0 || v2 < 0 || v3 < 0) {
                throw new IllegalArgumentException("Invalid base64url character.");
            }
            int triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
            out[outPos++] = (byte) (triple >>> 16);
            out[outPos++] = (byte) (triple >>> 8);
            out[outPos++] = (byte) triple;
            i += 4;
        }
        if (mod == 2) {
            int v0 = decodeSextet(input.charAt(i));
            int v1 = decodeSextet(input.charAt(i + 1));
            if (v0 < 0 || v1 < 0 || (v1 & 0x0F) != 0) {
                throw new IllegalArgumentException("Invalid trailing base64url bits.");
            }
            out[outPos++] = (byte) ((v0 << 2) | (v1 >>> 4));
        } else if (mod == 3) {
            int v0 = decodeSextet(input.charAt(i));
            int v1 = decodeSextet(input.charAt(i + 1));
            int v2 = decodeSextet(input.charAt(i + 2));
            if (v0 < 0 || v1 < 0 || v2 < 0 || (v2 & 0x03) != 0) {
                throw new IllegalArgumentException("Invalid trailing base64url bits.");
            }
            out[outPos++] = (byte) ((v0 << 2) | (v1 >>> 4));
            out[outPos++] = (byte) (((v1 & 0x0F) << 4) | (v2 >>> 2));
        }
        return out;
    }

    private static int decodeSextet(char c) {
        if (c >= 'A' && c <= 'Z') return c - 'A';
        if (c >= 'a' && c <= 'z') return c - 'a' + 26;
        if (c >= '0' && c <= '9') return c - '0' + 52;
        if (c == '-') return 62;
        if (c == '_') return 63;
        return -1;
    }
}
