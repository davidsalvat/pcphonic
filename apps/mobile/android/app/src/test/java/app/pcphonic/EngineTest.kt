package app.pcphonic

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.pcphonic_mobile.EngineException

class EngineTest {

    @Test
    fun a_damaged_identity_is_not_a_forgotten_computer() {
        // The computer still trusts this phone: never "the computer forgot you".
        assertEquals(Engine.StartError.IdentityDamaged, startErrorFor(EngineException.IdentityDamaged("x")))
        assertEquals(Engine.StartError.NeedsScan, startErrorFor(EngineException.InvalidConfig("x")))
        assertNull(startErrorFor(EngineException.AlreadyRunning("x")))
        assertEquals(Engine.StartError.Other, startErrorFor(EngineException.Audio("x")))
        assertEquals(Engine.StartError.Other, startErrorFor(UnsatisfiedLinkError()))
    }
}
