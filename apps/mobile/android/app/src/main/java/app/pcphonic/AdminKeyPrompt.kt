package app.pcphonic

import android.app.Activity
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import java.security.GeneralSecurityException
import java.security.Signature
import java.util.concurrent.Executors
import uniffi.pcphonic_mobile.AdminPurpose

/**
 * One administrator proof (spec §6.6): the system prompt ("Confirma que eres tú…") with the
 * phone's own fingerprint, face or screen lock, then the signature over the proof message.
 *
 * The framework `BiometricPrompt` (no extra library; any activity). Biometric failures fall back
 * to the screen lock, never to a PCphonic password. Call from the main thread, only from the
 * app's own screen in the foreground (sessions never start from a link or an intent, §6.4).
 * [onResult] runs on the main thread. Keystore work runs on one background thread.
 *
 * Security rule for the caller: show the prompt only for a challenge the user caused, that is a
 * `StartSession` or `AdminAction` challenge right after the user's own tap in the foreground, or a
 * `Reauth` challenge during this phone's own session with input. Drop any other `ProofChallenge`
 * silently, so a paired PC cannot make the prompt appear and collect a reflex confirmation.
 * Build the message with `adminProofMessage` from the *pinned* PC fingerprint and this phone's own
 * certificate, never from bytes the challenge carries.
 */
object AdminKeyPrompt {

    private val worker = Executors.newSingleThreadExecutor { r ->
        Thread(r, "pcphonic-admin-key").apply { isDaemon = true }
    }

    /**
     * Asks the user to confirm, then signs [message] (`adminProofMessage`, 121 bytes) with the
     * administrator key. Returns a [CancellationSignal] that closes the prompt (for example when
     * the PC withdraws the challenge).
     */
    fun sign(
        activity: Activity,
        key: AdminKey,
        backend: AndroidAdminKeyBackend,
        purpose: AdminPurpose,
        message: ByteArray,
        onResult: (AdminSignResult) -> Unit,
    ): CancellationSignal {
        require(message.size == AdminKey.MESSAGE_LEN) { "proof message length" }
        val cancel = CancellationSignal()
        val main = activity.mainExecutor
        val deliver: (AdminSignResult) -> Unit = { r -> main.execute { onResult(r) } }
        val prompt = buildPrompt(activity, purpose)

        if (backend.perUse()) {
            work(deliver) {
                when (val prepared = key.prepare()) {
                    is AdminKey.Prepared.Ready -> main.execute {
                        if (cancel.isCanceled) return@execute onResult(AdminSignResult.Cancelled)
                        safely(deliver) {
                            prompt.authenticate(
                                BiometricPrompt.CryptoObject(prepared.signature),
                                cancel,
                                main,
                                callback(deliver) { result ->
                                    val sig = result.cryptoObject?.signature
                                    if (sig == null) {
                                        deliver(AdminSignResult.Failed)
                                    } else {
                                        signOff(sig, message, deliver)
                                    }
                                },
                            )
                        }
                    }
                    else -> deliver(prepared.toResult())
                }
            }
        } else {
            // API 29: confirm first, then use the key inside its short window.
            if (!key.hasKey()) {
                deliver(AdminSignResult.Missing)
                return cancel
            }
            safely(deliver) {
                prompt.authenticate(
                    cancel,
                    main,
                    callback(deliver) {
                        work(deliver) {
                            when (val prepared = key.prepare()) {
                                is AdminKey.Prepared.Ready -> if (cancel.isCanceled) {
                                    // The PC withdrew the challenge while the prompt was closing.
                                    deliver(AdminSignResult.Cancelled)
                                } else {
                                    signNow(prepared.signature, message, deliver)
                                }
                                else -> deliver(prepared.toResult())
                            }
                        }
                    },
                )
            }
        }
        return cancel
    }

    /**
     * The line to show after a proof, or null when nothing needs saying (signed, or the user
     * closed the prompt themself).
     */
    fun messageFor(result: AdminSignResult): Int? = when (result) {
        AdminSignResult.Invalidated, AdminSignResult.Missing -> R.string.admin_key_invalidated
        is AdminSignResult.Signed, AdminSignResult.Cancelled, AdminSignResult.Failed -> null
    }

    /** The line to show when the PC makes this phone administrator and the key cannot be made. */
    fun messageFor(result: AdminKey.Ensured): Int? = when (result) {
        AdminKey.Ensured.NoScreenLock -> R.string.admin_key_needs_screen_lock
        is AdminKey.Ensured.Ready, AdminKey.Ensured.Failed -> null
    }

    private fun buildPrompt(activity: Activity, purpose: AdminPurpose): BiometricPrompt {
        val title = activity.getString(
            when (purpose) {
                AdminPurpose.START_SESSION -> R.string.admin_key_prompt_start
                AdminPurpose.REAUTH -> R.string.admin_key_prompt_reauth
                AdminPurpose.ADMIN_ACTION -> R.string.admin_key_prompt_action
            },
        )
        return BiometricPrompt.Builder(activity).setTitle(title).apply {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                setAllowedAuthenticators(
                    BiometricManager.Authenticators.BIOMETRIC_STRONG or
                        BiometricManager.Authenticators.DEVICE_CREDENTIAL,
                )
            } else {
                @Suppress("DEPRECATION")
                setDeviceCredentialAllowed(true)
            }
        }.build()
    }

    private fun callback(
        deliver: (AdminSignResult) -> Unit,
        onSuccess: (BiometricPrompt.AuthenticationResult) -> Unit,
    ) = object : BiometricPrompt.AuthenticationCallback() {
        override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) =
            onSuccess(result)

        override fun onAuthenticationError(errorCode: Int, errString: CharSequence?) =
            deliver(if (errorCode in CANCELLED) AdminSignResult.Cancelled else AdminSignResult.Failed)

        // A finger not recognized: the prompt stays open and says so itself.
        override fun onAuthenticationFailed() = Unit
    }

    /**
     * Runs Keystore work on the worker thread. A runtime failure (`ProviderException` from a
     * Keystore or StrongBox on some phones) becomes [AdminSignResult.Failed] instead of a crash,
     * so the caller always gets exactly one result.
     */
    private fun work(deliver: (AdminSignResult) -> Unit, body: () -> Unit) = worker.execute {
        try {
            body()
        } catch (_: RuntimeException) {
            deliver(AdminSignResult.Failed)
        }
    }

    /** Shows the prompt; a refusal by the framework (bad configuration) is [AdminSignResult.Failed]. */
    private fun safely(deliver: (AdminSignResult) -> Unit, show: () -> Unit) = try {
        show()
    } catch (_: RuntimeException) {
        deliver(AdminSignResult.Failed)
    }

    /** Signs on the worker thread (StrongBox can take a while) after a per-use confirmation. */
    private fun signOff(sig: Signature, message: ByteArray, deliver: (AdminSignResult) -> Unit) =
        work(deliver) { signNow(sig, message, deliver) }

    private fun signNow(sig: Signature, message: ByteArray, deliver: (AdminSignResult) -> Unit) {
        val der = try {
            AdminKey.sign(sig, message)
        } catch (_: GeneralSecurityException) {
            null
        }
        deliver(
            if (der != null && der.size <= AdminKey.MAX_SIGNATURE_LEN) {
                AdminSignResult.Signed(der)
            } else {
                AdminSignResult.Failed
            },
        )
    }

    private fun AdminKey.Prepared.toResult(): AdminSignResult = when (this) {
        is AdminKey.Prepared.Ready -> AdminSignResult.Failed
        AdminKey.Prepared.Missing -> AdminSignResult.Missing
        AdminKey.Prepared.Invalidated -> AdminSignResult.Invalidated
        AdminKey.Prepared.Failed -> AdminSignResult.Failed
    }

    /** The user closed the prompt, it timed out, or too many attempts: nothing is sent. */
    private val CANCELLED = setOf(
        BiometricPrompt.BIOMETRIC_ERROR_CANCELED,
        BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED,
        BiometricPrompt.BIOMETRIC_ERROR_TIMEOUT,
        BiometricPrompt.BIOMETRIC_ERROR_LOCKOUT,
        BiometricPrompt.BIOMETRIC_ERROR_LOCKOUT_PERMANENT,
    )
}
