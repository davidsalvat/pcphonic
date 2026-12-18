package app.pcphonic

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Log
import java.io.File
import java.nio.ByteBuffer
import java.security.GeneralSecurityException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import uniffi.pcphonic_mobile.Identity

/**
 * This phone's identity (certificate + private key) at rest (spec §3.4).
 *
 * `filesDir/identity.bin` = `iv(12) ‖ AES-256-GCM(u32 key_len ‖ key_pkcs8 ‖ cert_der)`, encrypted
 * with a non-exportable key kept in the Android Keystore (alias [KEY_ALIAS]). The file is
 * app-private and excluded from backup and device transfer; without the Keystore key (another
 * phone, a reset) it cannot be read, and a new identity is made on the next scan.
 *
 * Never log the identity or any part of it. Call off the main thread (Keystore and file I/O).
 */
object IdentityStore {
    private const val TAG = "pcphonic"
    private const val KEY_ALIAS = "pcphonic_identity_wrap"
    private const val KEYSTORE = "AndroidKeyStore"
    private const val FILE = "identity.bin"
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private const val IV_LEN = 12
    private const val TAG_BITS = 128

    /** The stored identity, or null if there is none or it cannot be read. */
    @Synchronized
    fun load(ctx: Context): Identity? {
        val file = File(ctx.filesDir, FILE)
        if (!file.exists()) return null
        val blob = try {
            file.readBytes()
        } catch (e: java.io.IOException) {
            Log.w(TAG, "identity unreadable: ${e.javaClass.simpleName}")
            return null
        }
        if (blob.size <= IV_LEN) return null
        val key = existingKey() ?: return null
        val plain = try {
            Cipher.getInstance(TRANSFORMATION).run {
                init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(TAG_BITS, blob, 0, IV_LEN))
                doFinal(blob, IV_LEN, blob.size - IV_LEN)
            }
        } catch (e: GeneralSecurityException) {
            Log.w(TAG, "identity cannot be decrypted: ${e.javaClass.simpleName}")
            return null
        }
        try {
            val buf = ByteBuffer.wrap(plain)
            if (plain.size < 4) return null
            val keyLen = buf.getInt()
            if (keyLen <= 0 || keyLen > plain.size - 4) return null
            val keyPkcs8 = ByteArray(keyLen).also { buf.get(it) }
            val certDer = ByteArray(buf.remaining()).also { buf.get(it) }
            return Identity(keyPkcs8, certDer)
        } finally {
            plain.fill(0)
        }
    }

    /**
     * The stored identity, or a new one (made by the Rust engine, then stored) when there is none
     * or it cannot be read. Null only if no identity can be made or stored.
     */
    @Synchronized
    fun loadOrCreate(ctx: Context): Identity? {
        load(ctx)?.let { return it }
        val fresh = Engine.generateIdentity() ?: return null
        return if (store(ctx, fresh)) fresh else null
    }

    /** Deletes the stored identity (and its Keystore key): the next scan makes a new one. */
    @Synchronized
    fun delete(ctx: Context) {
        File(ctx.filesDir, FILE).delete()
        try {
            KeyStore.getInstance(KEYSTORE).apply { load(null) }.deleteEntry(KEY_ALIAS)
        } catch (e: GeneralSecurityException) {
            Log.w(TAG, "identity key not deleted: ${e.javaClass.simpleName}")
        } catch (e: java.io.IOException) {
            Log.w(TAG, "identity key not deleted: ${e.javaClass.simpleName}")
        }
    }

    private fun store(ctx: Context, identity: Identity): Boolean {
        val plain = ByteBuffer.allocate(4 + identity.keyPkcs8.size + identity.certDer.size)
            .putInt(identity.keyPkcs8.size)
            .put(identity.keyPkcs8)
            .put(identity.certDer)
            .array()
        val file = File(ctx.filesDir, FILE)
        val tmp = File(ctx.filesDir, "$FILE.tmp")
        return try {
            // A fresh wrapping key per identity: an old key cannot open the new file, nor the reverse.
            val cipher = Cipher.getInstance(TRANSFORMATION).apply { init(Cipher.ENCRYPT_MODE, newKey()) }
            val sealed = cipher.doFinal(plain)
            // The Keystore picks the IV (caller-provided IVs are refused): store it in front.
            tmp.writeBytes(cipher.iv + sealed)
            if (!tmp.renameTo(file)) {
                file.delete()
                tmp.renameTo(file)
            }
            file.exists()
        } catch (e: GeneralSecurityException) {
            Log.w(TAG, "identity not stored: ${e.javaClass.simpleName}")
            false
        } catch (e: java.io.IOException) {
            Log.w(TAG, "identity not stored: ${e.javaClass.simpleName}")
            false
        } finally {
            plain.fill(0)
            tmp.delete()
        }
    }

    private fun existingKey(): SecretKey? = try {
        val ks = KeyStore.getInstance(KEYSTORE).apply { load(null) }
        (ks.getEntry(KEY_ALIAS, null) as? KeyStore.SecretKeyEntry)?.secretKey
    } catch (e: GeneralSecurityException) {
        Log.w(TAG, "identity key unavailable: ${e.javaClass.simpleName}")
        null
    } catch (e: java.io.IOException) {
        Log.w(TAG, "identity key unavailable: ${e.javaClass.simpleName}")
        null
    }

    /** A new AES-256-GCM key inside the Keystore (replaces any old one); it never leaves it. */
    private fun newKey(): SecretKey = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE).run {
        init(
            KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                // Usable only while the phone is unlocked: every read follows a tap (Start or a scan);
                // reconnections reuse the copy the engine already holds.
                .setUnlockedDeviceRequired(true)
                .build(),
        )
        generateKey()
    }
}
