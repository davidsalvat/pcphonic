package app.pcphonic

import java.security.KeyPair
import java.security.KeyPairGenerator
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AdminKeyTest {

    /** What the Keystore does, with a software key: same algorithm, same encodings. */
    private class FakeBackend(
        var screenLock: Boolean = true,
        var invalidated: Boolean = false,
    ) : AdminKeyBackend {
        var pair: KeyPair? = null
        var creates = 0
        var deletes = 0

        override fun exists() = pair != null

        /** When false, a fresh key is healthy even if the previous one was invalidated. */
        var invalidatedOnCreate = true

        override fun create(): CreateOutcome {
            if (!screenLock) return CreateOutcome.NoScreenLock
            if (!invalidatedOnCreate) invalidated = false
            creates++
            pair = KeyPairGenerator.getInstance("EC").apply {
                initialize(ECGenParameterSpec("secp256r1"))
            }.generateKeyPair()
            return CreateOutcome.Created
        }

        override fun publicKeySpki(): ByteArray? = pair?.public?.encoded

        override fun initSign(): Signature {
            val p = pair ?: throw AdminKeyMissing()
            if (invalidated) throw AdminKeyInvalidated()
            return Signature.getInstance("SHA256withECDSA").apply { initSign(p.private) }
        }

        override fun delete() {
            deletes++
            pair = null
        }
    }

    private val message = ByteArray(AdminKey.MESSAGE_LEN) { it.toByte() }

    @Test
    fun ensure_creates_once_and_exports_p256_spki() {
        val backend = FakeBackend()
        val key = AdminKey(backend)
        val first = key.ensure() as AdminKey.Ensured.Ready
        val second = key.ensure() as AdminKey.Ensured.Ready
        assertEquals(91, first.spki.size)
        assertTrue(AdminKey.isP256Spki(first.spki))
        assertArrayEquals(first.spki, second.spki)
        assertEquals(1, backend.creates)
        assertArrayEquals(first.spki, key.publicKeySpki())
    }

    @Test
    fun ensure_reports_no_screen_lock() {
        val key = AdminKey(FakeBackend(screenLock = false))
        assertEquals(AdminKey.Ensured.NoScreenLock, key.ensure())
        assertEquals(null, key.publicKeySpki())
    }

    @Test
    fun signature_is_der_and_verifies() {
        val backend = FakeBackend()
        val key = AdminKey(backend)
        key.ensure()
        val ready = key.prepare() as AdminKey.Prepared.Ready
        val der = AdminKey.sign(ready.signature, message)
        assertEquals(0x30, der[0].toInt())
        assertTrue(der.size in 8..72)
        val check = Signature.getInstance("SHA256withECDSA").apply {
            initVerify(backend.pair!!.public)
            update(message)
        }
        assertTrue(check.verify(der))
    }

    @Test
    fun invalidated_key_is_deleted() {
        val backend = FakeBackend()
        val key = AdminKey(backend)
        key.ensure()
        backend.invalidated = true
        assertEquals(AdminKey.Prepared.Invalidated, key.prepare())
        assertFalse(backend.exists())
        assertEquals(1, backend.deletes)
        // Made administrator again on the PC: a fresh key, never the dead one.
        backend.invalidated = false
        assertNotNull(key.ensure() as? AdminKey.Ensured.Ready)
        assertEquals(2, backend.creates)
    }

    @Test
    fun keystore_refusal_reports_failed_and_keeps_key() {
        val backend = object : AdminKeyBackend by FakeBackend() {
            override fun exists() = true
            override fun initSign(): Signature = throw java.security.UnrecoverableKeyException()
        }
        assertEquals(AdminKey.Prepared.Failed, AdminKey(backend).prepare())
    }

    @Test
    fun ensure_replaces_a_dead_key() {
        val backend = FakeBackend()
        val key = AdminKey(backend)
        val first = key.ensure() as AdminKey.Ensured.Ready
        backend.invalidated = true
        backend.invalidatedOnCreate = false
        val second = key.ensure() as AdminKey.Ensured.Ready
        assertFalse(first.spki.contentEquals(second.spki))
        assertEquals(2, backend.creates)
        assertEquals(1, backend.deletes)
    }

    @Test
    fun ensure_keeps_a_key_that_only_waits_for_confirmation() {
        val backend = object : AdminKeyBackend by FakeBackend() {
            override fun initSign(): Signature = throw java.security.InvalidKeyException("not confirmed")
        }
        val key = AdminKey(backend)
        key.ensure()
        assertNotNull(key.ensure() as? AdminKey.Ensured.Ready)
    }

    @Test
    fun keystore_runtime_failure_reports_failed() {
        val backend = object : AdminKeyBackend by FakeBackend() {
            override fun exists() = true
            override fun initSign(): Signature = throw java.security.ProviderException("Keystore operation failed")
        }
        assertEquals(AdminKey.Prepared.Failed, AdminKey(backend).prepare())
    }

    @Test
    fun missing_key_reports_missing() {
        assertEquals(AdminKey.Prepared.Missing, AdminKey(FakeBackend()).prepare())
    }

    @Test
    fun forget_deletes() {
        val backend = FakeBackend()
        val key = AdminKey(backend)
        key.ensure()
        key.forget()
        assertFalse(backend.exists())
        assertEquals(null, key.publicKeySpki())
    }

    @Test(expected = IllegalArgumentException::class)
    fun refuses_wrong_message_length() {
        val backend = FakeBackend()
        val key = AdminKey(backend)
        key.ensure()
        val ready = key.prepare() as AdminKey.Prepared.Ready
        AdminKey.sign(ready.signature, ByteArray(120))
    }

    @Test
    fun spki_check_refuses_other_keys() {
        assertFalse(AdminKey.isP256Spki(ByteArray(91)))
        val rsa = KeyPairGenerator.getInstance("RSA").apply { initialize(2048) }.generateKeyPair()
        assertFalse(AdminKey.isP256Spki(rsa.public.encoded))
        val p384 = KeyPairGenerator.getInstance("EC").apply {
            initialize(ECGenParameterSpec("secp384r1"))
        }.generateKeyPair()
        assertFalse(AdminKey.isP256Spki(p384.public.encoded))
    }

    @Test
    fun signed_result_prints_no_bytes() {
        val text = AdminSignResult.Signed(byteArrayOf(0x30, 0x44, 0x02)).toString()
        assertFalse(text.contains("48"))
        assertFalse(text.contains("[B@"))
    }
}
