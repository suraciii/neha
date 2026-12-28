package ai.neha.android;

import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.Base64;
import java.util.Collections;
import java.util.HashMap;
import java.util.Map;
import javax.crypto.AEADBadTagException;
import javax.crypto.Cipher;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * Encrypted encoding for Push secret fields stored in Android preferences.
 *
 * <p>Every protected value is {@code enc:v1:} followed by standard Base64 of a
 * random 12-byte IV and the AES-GCM ciphertext with its tag, using a 256-bit
 * key from {@link PushSecretKey}. Values without the prefix are legacy
 * plaintext and are returned with {@code needsMigration} set so callers can
 * immediately replace the whole batch with encrypted values.
 *
 * <p>A batch is either fully readable, unreadable (one tampered, malformed, or
 * invalidated-key value) or temporarily unavailable (key-store failure). The
 * latter two are reported in {@link Decoded} so callers clear only the broken
 * record and leave every record untouched while the key store is unavailable.
 * Encryption failures return {@code null} and never fall back to plaintext.
 */
final class PushSecretStore {

    static final String PREFIX = "enc:v1:";
    static final int IV_BYTES = 12;

    private static final int TAG_BITS = 128;
    private static final String TRANSFORMATION = "AES/GCM/NoPadding";

    /** Authenticated-encryption boundary; tests and Android KeyStore both supply one. */
    interface Aead {
        /** Returns the 12-byte IV followed by ciphertext and authentication tag. */
        byte[] encrypt(byte[] plaintext) throws GeneralSecurityException;

        /** Accepts and authenticates the 12-byte IV followed by ciphertext and tag. */
        byte[] decrypt(byte[] sealed) throws GeneralSecurityException;
    }

    /** Result of decoding one record's stored secret fields. */
    static final class Decoded {
        final Map<String, String> values;
        final boolean needsMigration;
        final boolean unreadable;
        final boolean unavailable;

        Decoded(
            Map<String, String> values,
            boolean needsMigration,
            boolean unreadable,
            boolean unavailable
        ) {
            this.values = values;
            this.needsMigration = needsMigration;
            this.unreadable = unreadable;
            this.unavailable = unavailable;
        }
    }

    private final Aead aead;

    private PushSecretStore(Aead aead) {
        this.aead = aead;
    }

    static PushSecretStore withAead(Aead aead) {
        if (aead == null) throw new IllegalArgumentException("aead");
        return new PushSecretStore(aead);
    }

    /** Uses a caller-owned AES key, including a non-exportable Android KeyStore key. */
    static PushSecretStore withKey(final SecretKey key) {
        if (key == null) throw new IllegalArgumentException("key");
        return new PushSecretStore(
            new Aead() {
                @Override
                public byte[] encrypt(byte[] plaintext) throws GeneralSecurityException {
                    return seal(key, plaintext);
                }

                @Override
                public byte[] decrypt(byte[] sealed) throws GeneralSecurityException {
                    return open(key, sealed);
                }
            }
        );
    }

    /**
     * Decodes every non-empty stored field. Missing or empty fields stay absent
     * from {@code values}; legacy plaintext is returned with
     * {@code needsMigration} set.
     */
    Decoded decode(Map<String, String> stored) {
        Map<String, String> values = new HashMap<>();
        boolean needsMigration = false;
        for (Map.Entry<String, String> entry : stored.entrySet()) {
            String field = entry.getKey();
            String value = entry.getValue();
            if (value == null || value.isEmpty()) continue;
            if (!value.startsWith(PREFIX)) {
                values.put(field, value);
                needsMigration = true;
                continue;
            }
            byte[] sealed;
            try {
                sealed = Base64.getDecoder().decode(value.substring(PREFIX.length()));
            } catch (IllegalArgumentException malformed) {
                return new Decoded(Collections.emptyMap(), false, true, false);
            }
            if (sealed.length <= IV_BYTES) {
                return new Decoded(Collections.emptyMap(), false, true, false);
            }
            byte[] plaintext;
            try {
                plaintext = aead.decrypt(sealed);
            } catch (GeneralSecurityException | RuntimeException failed) {
                boolean permanent = isPermanentFailure(failed);
                return new Decoded(Collections.emptyMap(), false, permanent, !permanent);
            }
            if (plaintext == null) {
                return new Decoded(Collections.emptyMap(), false, false, true);
            }
            values.put(field, new String(plaintext, StandardCharsets.UTF_8));
        }
        return new Decoded(values, needsMigration, false, false);
    }

    /**
     * Encrypts every non-empty field. Returns {@code null} when encryption is
     * temporarily unavailable so callers leave stored values untouched; never
     * returns plaintext.
     */
    Map<String, String> protect(Map<String, String> plaintext) {
        Map<String, String> protectedValues = new HashMap<>();
        for (Map.Entry<String, String> entry : plaintext.entrySet()) {
            String value = entry.getValue();
            if (value == null || value.isEmpty()) continue;
            byte[] sealed;
            try {
                sealed = aead.encrypt(value.getBytes(StandardCharsets.UTF_8));
            } catch (GeneralSecurityException | RuntimeException failed) {
                return null;
            }
            if (sealed == null || sealed.length <= IV_BYTES) return null;
            protectedValues.put(
                entry.getKey(),
                PREFIX + Base64.getEncoder().encodeToString(sealed)
            );
        }
        return protectedValues;
    }

    /** Seals with standard AES-GCM; the random 12-byte IV prefixes the payload. */
    static byte[] seal(SecretKey key, byte[] plaintext) throws GeneralSecurityException {
        Cipher cipher = Cipher.getInstance(TRANSFORMATION);
        cipher.init(Cipher.ENCRYPT_MODE, key);
        byte[] iv = cipher.getIV();
        if (iv == null || iv.length != IV_BYTES) {
            throw new GeneralSecurityException("unexpected AES-GCM IV length");
        }
        byte[] ciphertext = cipher.doFinal(plaintext);
        byte[] sealed = new byte[IV_BYTES + ciphertext.length];
        System.arraycopy(iv, 0, sealed, 0, IV_BYTES);
        System.arraycopy(ciphertext, 0, sealed, IV_BYTES, ciphertext.length);
        return sealed;
    }

    /** Opens an {@code iv || ciphertext+tag} payload produced by {@link #seal}. */
    static byte[] open(SecretKey key, byte[] sealed) throws GeneralSecurityException {
        if (sealed == null || sealed.length <= IV_BYTES) {
            throw new AEADBadTagException("truncated Push secret");
        }
        Cipher cipher = Cipher.getInstance(TRANSFORMATION);
        cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(TAG_BITS, sealed, 0, IV_BYTES));
        return cipher.doFinal(sealed, IV_BYTES, sealed.length - IV_BYTES);
    }

    private static boolean isPermanentFailure(Throwable failed) {
        for (Throwable cause = failed; cause != null; cause = cause.getCause()) {
            if (cause instanceof AEADBadTagException) return true;
            if (
                "android.security.keystore.KeyPermanentlyInvalidatedException".equals(
                    cause.getClass().getName()
                )
                    || "KeyPermanentlyInvalidatedException".equals(
                        cause.getClass().getSimpleName()
                    )
            ) {
                return true;
            }
            if (cause.getCause() == cause) break;
        }
        return false;
    }
}
