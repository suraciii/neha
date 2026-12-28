package ai.neha.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.Base64;
import java.util.Collections;
import java.util.HashMap;
import java.util.Map;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import org.junit.Test;

public final class PushSecretStoreTest {

    /** Mirrors Android's permanently-invalidated key signal without an Android dependency. */
    private static final class KeyPermanentlyInvalidatedException extends GeneralSecurityException {}

    private static SecretKey aesKey() throws Exception {
        KeyGenerator generator = KeyGenerator.getInstance("AES");
        generator.init(256);
        return generator.generateKey();
    }

    private static Map<String, String> fields(String... pairs) {
        Map<String, String> fields = new HashMap<>();
        for (int index = 0; index + 1 < pairs.length; index += 2) {
            fields.put(pairs[index], pairs[index + 1]);
        }
        return fields;
    }

    @Test
    public void roundTripsProtectedSecretsWithFreshIvAndNoPlaintextLeak() throws Exception {
        PushSecretStore store = PushSecretStore.withKey(aesKey());
        Map<String, String> plaintext = fields(
            "privateKey",
            "private-key-材料",
            "auth",
            "auth-token",
            "streamToken",
            "",
            "empty",
            null
        );
        Map<String, String> protectedFields = store.protect(plaintext);

        assertNotNull(protectedFields);
        assertTrue(protectedFields.size() == 2);
        assertFalse(protectedFields.containsKey("streamToken"));
        assertFalse(protectedFields.containsKey("empty"));
        String protectedAuth = protectedFields.get("auth");
        assertTrue(protectedAuth.startsWith(PushSecretStore.PREFIX));
        assertFalse(protectedAuth.contains("auth-token"));
        byte[] payload = Base64.getDecoder().decode(
            protectedAuth.substring(PushSecretStore.PREFIX.length())
        );
        assertEquals(
            PushSecretStore.IV_BYTES + "auth-token".getBytes(StandardCharsets.UTF_8).length + 16,
            payload.length
        );

        PushSecretStore.Decoded decoded = store.decode(protectedFields);
        assertFalse(decoded.unreadable);
        assertFalse(decoded.unavailable);
        assertFalse(decoded.needsMigration);
        assertEquals("private-key-材料", decoded.values.get("privateKey"));
        assertEquals("auth-token", decoded.values.get("auth"));

        Map<String, String> second = store.protect(plaintext);
        assertNotNull(second);
        assertFalse(protectedAuth.equals(second.get("auth")));
        assertEquals("auth-token", store.decode(second).values.get("auth"));
    }

    @Test
    public void rejectsTamperedAndMalformedCiphertext() throws Exception {
        PushSecretStore store = PushSecretStore.withKey(aesKey());
        Map<String, String> protectedFields = store.protect(fields("auth", "auth-token"));
        String protectedValue = protectedFields.get("auth");
        byte[] payload = Base64.getDecoder().decode(
            protectedValue.substring(PushSecretStore.PREFIX.length())
        );
        payload[payload.length - 1] ^= 0x01;
        String tampered = PushSecretStore.PREFIX + Base64.getEncoder().encodeToString(payload);

        assertTrue(store.decode(Collections.singletonMap("auth", tampered)).unreadable);
        assertTrue(
            store.decode(
                Collections.singletonMap("auth", PushSecretStore.PREFIX + "not-base64")
            ).unreadable
        );
        assertTrue(
            store.decode(
                Collections.singletonMap("auth", PushSecretStore.PREFIX + "AAAA")
            ).unreadable
        );
    }

    @Test
    public void marksLegacyPlaintextForEncryptedMigrationAcrossTheBatch() throws Exception {
        PushSecretStore store = PushSecretStore.withKey(aesKey());
        Map<String, String> stored = new HashMap<>();
        stored.put("token", "legacy-plain-token");
        stored.put("privateKey", store.protect(fields("privateKey", "encrypted-key")).get("privateKey"));

        PushSecretStore.Decoded legacy = store.decode(stored);
        assertFalse(legacy.unreadable);
        assertFalse(legacy.unavailable);
        assertTrue(legacy.needsMigration);
        assertEquals("legacy-plain-token", legacy.values.get("token"));
        assertEquals("encrypted-key", legacy.values.get("privateKey"));

        Map<String, String> migrated = store.protect(legacy.values);
        assertNotNull(migrated);
        assertTrue(migrated.get("token").startsWith(PushSecretStore.PREFIX));
        PushSecretStore.Decoded read = store.decode(migrated);
        assertFalse(read.needsMigration);
        assertEquals("legacy-plain-token", read.values.get("token"));
    }

    @Test
    public void oldKeyRecordsAreUnreadableAndAFreshKeyRecovers() throws Exception {
        String sealedWithOldKey = PushSecretStore.withKey(aesKey())
            .protect(fields("auth", "auth-secret"))
            .get("auth");
        PushSecretStore replacement = PushSecretStore.withKey(aesKey());

        PushSecretStore.Decoded old = replacement.decode(
            Collections.singletonMap("auth", sealedWithOldKey)
        );
        assertTrue(old.unreadable);
        assertFalse(old.unavailable);
        assertTrue(old.values.isEmpty());

        Map<String, String> fresh = replacement.protect(fields("auth", "fresh-auth-secret"));
        assertNotNull(fresh);
        assertEquals("fresh-auth-secret", replacement.decode(fresh).values.get("auth"));
    }

    @Test
    public void permanentInvalidationAndTransientFailureClearOrPreserveButNeverLeakPlaintext()
        throws Exception {
        String sealed = PushSecretStore.PREFIX
            + Base64.getEncoder().encodeToString(new byte[PushSecretStore.IV_BYTES + 1]);
        PushSecretStore invalidated = PushSecretStore.withAead(
            new PushSecretStore.Aead() {
                @Override
                public byte[] encrypt(byte[] plaintext) {
                    return null;
                }

                @Override
                public byte[] decrypt(byte[] sealed) throws GeneralSecurityException {
                    throw new KeyPermanentlyInvalidatedException();
                }
            }
        );
        PushSecretStore.Decoded permanent = invalidated.decode(
            Collections.singletonMap("auth", sealed)
        );
        assertTrue(permanent.unreadable);
        assertFalse(permanent.unavailable);

        PushSecretStore unavailable = PushSecretStore.withAead(
            new PushSecretStore.Aead() {
                @Override
                public byte[] encrypt(byte[] plaintext) throws GeneralSecurityException {
                    throw new GeneralSecurityException("keystore busy");
                }

                @Override
                public byte[] decrypt(byte[] sealed) throws GeneralSecurityException {
                    throw new GeneralSecurityException("keystore busy");
                }
            }
        );
        PushSecretStore.Decoded temporary = unavailable.decode(
            Collections.singletonMap("auth", sealed)
        );
        assertTrue(temporary.unavailable);
        assertFalse(temporary.unreadable);
        assertNull(unavailable.protect(fields("auth", "legacy-plain-token")));
    }
}
