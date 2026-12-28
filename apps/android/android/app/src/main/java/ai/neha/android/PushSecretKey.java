package ai.neha.android;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyPermanentlyInvalidatedException;
import android.security.keystore.KeyProperties;
import java.io.IOException;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.security.KeyStoreException;
import java.security.cert.CertificateException;
import java.util.Map;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;

/**
 * Android KeyStore key acquisition for {@link PushSecretStore}.
 *
 * <p>One app-private, non-exportable 256-bit AES key protects the Push secret
 * fields. A permanently invalidated key is removed and lazily recreated; the
 * records that used the old key decode as unreadable once so they are cleared
 * and the next sync can re-register with a fresh key.
 *
 * <p>The store is created lazily; key-store failure never escapes these
 * helpers, it is reported as an unavailable batch.
 */
final class PushSecretKey {

    private static final String PROVIDER = "AndroidKeyStore";
    private static final String ALIAS = "neha.push.secrets";
    private static final Object LOCK = new Object();

    private static PushSecretStore store;

    private PushSecretKey() {}

    static PushSecretStore store() {
        synchronized (LOCK) {
            if (store == null) store = PushSecretStore.withAead(new KeyStoreAead());
            return store;
        }
    }

    static PushSecretStore.Decoded decode(Map<String, String> stored) {
        return store().decode(stored);
    }

    static Map<String, String> protect(Map<String, String> plaintext) {
        return store().protect(plaintext);
    }

    private static SecretKey loadOrCreateKey() throws GeneralSecurityException {
        KeyStore keyStore = KeyStore.getInstance(PROVIDER);
        try {
            keyStore.load(null);
        } catch (IOException | CertificateException failed) {
            throw new KeyStoreException("unable to load AndroidKeyStore", failed);
        }
        KeyStore.Entry entry = keyStore.getEntry(ALIAS, null);
        if (entry instanceof KeyStore.SecretKeyEntry) {
            return ((KeyStore.SecretKeyEntry) entry).getSecretKey();
        }
        KeyGenerator generator = KeyGenerator.getInstance(
            KeyProperties.KEY_ALGORITHM_AES,
            PROVIDER
        );
        generator.init(
            new KeyGenParameterSpec.Builder(
                ALIAS,
                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        );
        return generator.generateKey();
    }

    private static void deleteKey() {
        try {
            KeyStore keyStore = KeyStore.getInstance(PROVIDER);
            keyStore.load(null);
            if (keyStore.containsAlias(ALIAS)) keyStore.deleteEntry(ALIAS);
        } catch (GeneralSecurityException | IOException ignored) {
            // The next cipher operation reports any remaining KeyStore error.
        }
    }

    private static final class KeyStoreAead implements PushSecretStore.Aead {
        private SecretKey key;

        @Override
        public synchronized byte[] encrypt(byte[] plaintext) throws GeneralSecurityException {
            try {
                return PushSecretStore.seal(currentKey(), plaintext);
            } catch (KeyPermanentlyInvalidatedException invalidated) {
                invalidate();
                throw invalidated;
            }
        }

        @Override
        public synchronized byte[] decrypt(byte[] sealed) throws GeneralSecurityException {
            try {
                return PushSecretStore.open(currentKey(), sealed);
            } catch (KeyPermanentlyInvalidatedException invalidated) {
                invalidate();
                throw invalidated;
            }
        }

        private SecretKey currentKey() throws GeneralSecurityException {
            if (key == null) key = loadOrCreateKey();
            return key;
        }

        private void invalidate() {
            key = null;
            deleteKey();
        }
    }
}
