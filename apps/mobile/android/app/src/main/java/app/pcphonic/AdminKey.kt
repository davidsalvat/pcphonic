package app.pcphonic

import java.io.IOException
import java.security.GeneralSecurityException
import java.security.Signature

/**
 * This phone's administrator key (spec §6.6): a P-256 key in the Android Keystore, device-bound
 * (never a synced passkey), usable only after strong biometrics or the screen lock, and destroyed
 * by Android when a new fingerprint or face is enrolled.
 *
 * The PC stores [publicKeySpki] when it makes this phone an administrator; afterwards every proof
 * is a signature over the 121-byte message the Rust engine builds (`adminProofMessage`), made
 * after the system prompt ([AdminKeyPrompt]). One key per phone, registered with every PC that
 * makes it an administrator.
 *
 * Pure logic over [AdminKeyBackend], so it runs in JVM tests; the Keystore lives in
 * [AndroidAdminKeyBackend]. Never log keys, signatures or messages. Call off the main thread,
 * except [sign] from the prompt's callback.
 */
class AdminKey(private val backend: AdminKeyBackend) {

    sealed interface Ensured {
        /** The key exists; [spki] is its 91-byte P-256 SubjectPublicKeyInfo for the PC. */
        class Ready(val spki: ByteArray) : Ensured {
            override fun toString() = "Ready"
        }

        /** The phone has no screen lock: nothing can protect the key. */
        data object NoScreenLock : Ensured

        /** The Keystore refused (rare: a broken Keystore). */
        data object Failed : Ensured
    }

    sealed interface Prepared {
        /** A signature initialized with the key, waiting for the user's confirmation. */
        class Ready(val signature: Signature) : Prepared {
            override fun toString() = "Ready"
        }

        /** No key: this phone is not an administrator (or forgot it). */
        data object Missing : Prepared

        /**
         * Android destroyed the key (new fingerprint or face, screen lock removed). It is now
         * deleted here too; the PC must make this phone administrator again.
         */
        data object Invalidated : Prepared

        /** The Keystore refused for another reason (on API 29: no confirmation in the window). */
        data object Failed : Prepared
    }

    /**
     * The key's public half, creating the key first when there is none. A working key is reused,
     * never replaced: the PCs that know it keep working. A dead key (invalidated by Android, or
     * made for an older Android this phone was updated from) is replaced, so the PC never stores a
     * key that cannot sign.
     */
    @Synchronized
    fun ensure(): Ensured {
        if (backend.exists() && isDead()) backend.delete()
        if (!backend.exists()) {
            when (backend.create()) {
                CreateOutcome.Created -> Unit
                CreateOutcome.NoScreenLock -> return Ensured.NoScreenLock
                CreateOutcome.Failed -> return Ensured.Failed
            }
        }
        val spki = backend.publicKeySpki()
        return if (spki != null && isP256Spki(spki)) Ensured.Ready(spki) else Ensured.Failed
    }

    /** Whether this phone holds an administrator key. */
    @Synchronized
    fun hasKey(): Boolean = backend.exists()

    /** The public key, or null when there is no key. Never creates one. */
    @Synchronized
    fun publicKeySpki(): ByteArray? = if (backend.exists()) backend.publicKeySpki() else null

    /** A signature ready for [sign] once the user confirms. Deletes an invalidated key. */
    @Synchronized
    fun prepare(): Prepared {
        if (!backend.exists()) return Prepared.Missing
        return try {
            Prepared.Ready(backend.initSign())
        } catch (_: AdminKeyMissing) {
            Prepared.Missing
        } catch (_: AdminKeyInvalidated) {
            backend.delete()
            Prepared.Invalidated
        } catch (_: GeneralSecurityException) {
            Prepared.Failed
        } catch (_: IOException) {
            Prepared.Failed
        } catch (_: RuntimeException) {
            // ProviderException ("Keystore operation failed") and kin on some phones.
            Prepared.Failed
        }
    }

    /**
     * Whether Android has destroyed the key. Any other refusal (on API 29: "not confirmed yet")
     * means the key is alive.
     */
    private fun isDead(): Boolean = try {
        backend.initSign()
        false
    } catch (_: AdminKeyInvalidated) {
        true
    } catch (_: Exception) {
        false
    }

    /** Deletes the key (every PC must make this phone administrator again). */
    @Synchronized
    fun forget() = backend.delete()

    companion object {
        /** WS1 `PROOF_MESSAGE_LEN`. */
        const val MESSAGE_LEN = 121

        /** WS6 `MAX_SIGNATURE_LEN`: the longest DER ECDSA P-256 signature. */
        const val MAX_SIGNATURE_LEN = 72

        /** `PublicKey.getEncoded()` of a P-256 key starts with these 26 bytes (WS1 `P256_SPKI_PREFIX`). */
        private val SPKI_PREFIX = byteArrayOf(
            0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86.toByte(), 0x48, 0xce.toByte(), 0x3d,
            0x02, 0x01, 0x06, 0x08, 0x2a, 0x86.toByte(), 0x48, 0xce.toByte(), 0x3d, 0x03, 0x01,
            0x07, 0x03, 0x42, 0x00,
        )

        /** Whether [spki] is exactly what the PC accepts: P-256, uncompressed point, 91 bytes. */
        fun isP256Spki(spki: ByteArray): Boolean =
            spki.size == SPKI_PREFIX.size + 65 &&
                spki.copyOfRange(0, SPKI_PREFIX.size).contentEquals(SPKI_PREFIX) &&
                spki[SPKI_PREFIX.size] == 0x04.toByte()

        /**
         * Signs the proof message with a [Prepared.Ready] signature after the user confirmed:
         * ECDSA P-256 / SHA-256, ASN.1 DER, as the PC verifies it.
         *
         * @throws IllegalArgumentException if [message] is not [MESSAGE_LEN] bytes.
         * @throws java.security.SignatureException if the user has not confirmed.
         */
        fun sign(signature: Signature, message: ByteArray): ByteArray {
            require(message.size == MESSAGE_LEN) { "proof message length" }
            signature.update(message)
            return signature.sign()
        }
    }
}

/** What [AdminKey] needs from a key store: the Keystore in the app, software keys in tests. */
interface AdminKeyBackend {
    fun exists(): Boolean

    fun create(): CreateOutcome

    /** `PublicKey.getEncoded()` of the key, or null when there is none. */
    fun publicKeySpki(): ByteArray?

    /**
     * A `SHA256withECDSA` signature initialized with the private key.
     *
     * @throws AdminKeyInvalidated when Android destroyed the key.
     * @throws AdminKeyMissing when there is no key.
     */
    fun initSign(): Signature

    fun delete()
}

enum class CreateOutcome { Created, NoScreenLock, Failed }

/** The key was permanently invalidated (a new fingerprint or face, the screen lock removed). */
class AdminKeyInvalidated : Exception()

/** There is no administrator key. */
class AdminKeyMissing : Exception()

/** The outcome of one proof ([AdminKeyPrompt.sign]). */
sealed interface AdminSignResult {
    /** The DER signature to send in `ProofResponse`. */
    class Signed(val der: ByteArray) : AdminSignResult {
        override fun toString() = "Signed"
    }

    /** The user closed the prompt, or failed it too many times. Nothing is sent. */
    data object Cancelled : AdminSignResult

    /** Show `admin_key_invalidated`; the key is deleted. */
    data object Invalidated : AdminSignResult

    /** This phone has no administrator key. */
    data object Missing : AdminSignResult

    /** The phone cannot show the prompt (no screen lock, or the Keystore failed). */
    data object Failed : AdminSignResult
}
