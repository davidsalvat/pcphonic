package app.pcphonic

import android.app.KeyguardManager
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyInfo
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import android.util.Log
import java.security.GeneralSecurityException
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.ProviderException
import java.security.Signature
import java.security.spec.ECGenParameterSpec

/**
 * The administrator key in the Android Keystore (spec §6.6), alias [ALIAS]: EC P-256, sign only,
 * SHA-256, in StrongBox when the phone has it, else in the TEE. Device-bound and not exportable.
 *
 * - API 30+: every signature needs its own confirmation, by strong biometrics or the screen lock
 *   (`AUTH_BIOMETRIC_STRONG | AUTH_DEVICE_CREDENTIAL`, timeout 0), bound to the operation through
 *   `BiometricPrompt.CryptoObject`.
 * - API 29: the framework cannot combine a crypto object with the screen lock, so the key is usable
 *   for [AUTH_WINDOW_S] seconds after a confirmation and [AdminKeyPrompt] signs right after it.
 *
 * `setInvalidatedByBiometricEnrollment(true)` is set as the spec asks, but Android applies it only
 * to keys that biometrics alone unlock: with the screen-lock fallback (both paths above) a new
 * fingerprint does not destroy the key. Anyone who can enroll a fingerprint knows the screen lock,
 * which unlocks this key anyway; the protection against that is on the PC (forget the phone, five
 * failed proofs lock it). Android still destroys the key when the screen lock is removed or reset.
 */
class AndroidAdminKeyBackend(private val ctx: Context) : AdminKeyBackend {

    private fun keyStore(): KeyStore = KeyStore.getInstance(KEYSTORE).apply { load(null) }

    override fun exists(): Boolean = try {
        keyStore().containsAlias(ALIAS)
    } catch (e: GeneralSecurityException) {
        Log.w(TAG, "admin key store unreadable: ${e.javaClass.simpleName}")
        false
    } catch (e: java.io.IOException) {
        Log.w(TAG, "admin key store unreadable: ${e.javaClass.simpleName}")
        false
    }

    override fun create(): CreateOutcome {
        val keyguard = ctx.getSystemService(KeyguardManager::class.java)
        if (keyguard == null || !keyguard.isDeviceSecure) return CreateOutcome.NoScreenLock
        val strongBox = ctx.packageManager.hasSystemFeature(PackageManager.FEATURE_STRONGBOX_KEYSTORE)
        if (strongBox) {
            try {
                generate(strongBox = true)
                return CreateOutcome.Created
            } catch (_: StrongBoxUnavailableException) {
                // Advertised but busy or missing: the TEE below.
            } catch (e: ProviderException) {
                Log.w(TAG, "StrongBox refused the admin key: ${e.javaClass.simpleName}")
            } catch (e: GeneralSecurityException) {
                Log.w(TAG, "StrongBox refused the admin key: ${e.javaClass.simpleName}")
            }
        }
        return try {
            generate(strongBox = false)
            CreateOutcome.Created
        } catch (e: GeneralSecurityException) {
            Log.w(TAG, "admin key not created: ${e.javaClass.simpleName}")
            CreateOutcome.Failed
        } catch (e: ProviderException) {
            Log.w(TAG, "admin key not created: ${e.javaClass.simpleName}")
            CreateOutcome.Failed
        } catch (e: IllegalStateException) {
            // The screen lock went away between the check and the generation.
            Log.w(TAG, "admin key not created: ${e.javaClass.simpleName}")
            CreateOutcome.NoScreenLock
        }
    }

    private fun generate(strongBox: Boolean) {
        val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_SIGN)
            .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
            .setDigests(KeyProperties.DIGEST_SHA256)
            .setUserAuthenticationRequired(true)
            .setInvalidatedByBiometricEnrollment(true)
            .setUnlockedDeviceRequired(true)
            .setIsStrongBoxBacked(strongBox)
            .apply {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    setUserAuthenticationParameters(
                        0,
                        KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL,
                    )
                } else {
                    @Suppress("DEPRECATION")
                    setUserAuthenticationValidityDurationSeconds(AUTH_WINDOW_S)
                }
            }
            .build()
        KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, KEYSTORE).run {
            initialize(spec)
            generateKeyPair()
        }
    }

    override fun publicKeySpki(): ByteArray? = try {
        keyStore().getCertificate(ALIAS)?.publicKey?.encoded
    } catch (e: GeneralSecurityException) {
        Log.w(TAG, "admin public key unreadable: ${e.javaClass.simpleName}")
        null
    } catch (e: java.io.IOException) {
        Log.w(TAG, "admin public key unreadable: ${e.javaClass.simpleName}")
        null
    }

    override fun initSign(): Signature {
        val key = keyStore().getKey(ALIAS, null) as? PrivateKey ?: throw AdminKeyMissing()
        return try {
            Signature.getInstance(SIGNATURE).apply { initSign(key) }
        } catch (_: KeyPermanentlyInvalidatedException) {
            throw AdminKeyInvalidated()
        }
    }

    override fun delete() {
        try {
            keyStore().deleteEntry(ALIAS)
        } catch (e: GeneralSecurityException) {
            Log.w(TAG, "admin key not deleted: ${e.javaClass.simpleName}")
        }
    }

    /**
     * Whether each use is confirmed through a crypto object (API 30+), rather than inside a
     * short window after any confirmation (API 29).
     */
    fun perUse(): Boolean = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R

    /** Whether the key lives in StrongBox or the TEE, for the diagnostics ("secure hardware"). */
    fun inSecureHardware(): Boolean = try {
        val key = keyStore().getKey(ALIAS, null) as? PrivateKey
        key != null && KeyFactory.getInstance(key.algorithm, KEYSTORE)
            .getKeySpec(key, KeyInfo::class.java).let {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    it.securityLevel == KeyProperties.SECURITY_LEVEL_STRONGBOX ||
                        it.securityLevel == KeyProperties.SECURITY_LEVEL_TRUSTED_ENVIRONMENT
                } else {
                    @Suppress("DEPRECATION")
                    it.isInsideSecureHardware
                }
            }
    } catch (e: GeneralSecurityException) {
        Log.w(TAG, "admin key info unreadable: ${e.javaClass.simpleName}")
        false
    }

    companion object {
        private const val TAG = "pcphonic"
        private const val KEYSTORE = "AndroidKeyStore"
        private const val SIGNATURE = "SHA256withECDSA"
        const val ALIAS = "pcphonic_admin_key"

        /** API 29 only: how long the key stays usable after a confirmation. */
        const val AUTH_WINDOW_S = 10
    }
}
