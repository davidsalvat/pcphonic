package app.pcphonic

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.pcphonic_mobile.EngineException
import uniffi.pcphonic_mobile.InputPreset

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

    @Test
    fun the_raw_source_falls_back_to_voice_recognition() {
        assertEquals(InputPreset.UNPROCESSED, rawSourceFor("true"))
        assertEquals(InputPreset.VOICE_RECOGNITION, rawSourceFor("false"))
        assertEquals(InputPreset.VOICE_RECOGNITION, rawSourceFor(null))
    }

    @Test
    fun the_default_source_is_the_raw_one_unless_the_developer_chose() {
        // Device run 2's listening test ranked the raw source first (spec §8 3b.4).
        assertEquals(InputPreset.UNPROCESSED, presetFor(null, "true"))
        assertEquals(InputPreset.VOICE_RECOGNITION, presetFor(null, null))
        assertEquals(InputPreset.VOICE_COMMUNICATION, presetFor(InputPreset.VOICE_COMMUNICATION, "true"))
    }
}
