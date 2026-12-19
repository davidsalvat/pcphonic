//! Voice profiles as data (§4): one plain `Copy` struct of numbers per way of holding the phone.
//!
//! [`ProfileId`] travels as a `u8` (phase 3b), under the same rule as `ModuleId`: a value is
//! never reused. The EQ shapes that every profile shares are the `*_HZ` / `*_Q` constants.

/// Which built-in profile. The numeric values go on the wire and are never reused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum ProfileId {
    /// Phone held to the ear.
    Ear = 0,
    /// Phone in the hand (the default).
    Hand = 1,
    /// Phone lying on a table.
    Table = 2,
    /// Speaker far from the phone.
    Far = 3,
}

impl ProfileId {
    /// The profile with wire value `v`, if any.
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Ear),
            1 => Some(Self::Hand),
            2 => Some(Self::Table),
            3 => Some(Self::Far),
            _ => None,
        }
    }
}

/// The numbers of one profile (§4). Gains in dB, frequencies in Hz.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct VoiceProfile {
    /// Corner of the 4th-order Butterworth high-pass.
    pub hpf_hz: f32,
    /// Gain of the low shelf at [`LOW_SHELF_HZ`].
    pub low_shelf_db: f32,
    /// Centre and gain of the mud cut (peaking, Q [`MUD_Q`]).
    pub mud_hz: f32,
    pub mud_db: f32,
    /// Centre and gain of the presence boost (peaking, Q [`PRESENCE_Q`]).
    pub presence_hz: f32,
    pub presence_db: f32,
    /// Gain of the air high shelf at [`AIR_HZ`].
    pub air_db: f32,
    /// Largest attenuation of the denoiser (level of the dry path under the denoised one).
    pub denoise_atten_db: f32,
    /// Top of the leveler's gain clamp.
    pub leveler_max_db: f32,
    /// Largest de-esser reduction.
    pub deesser_max_db: f32,
}

/// Corner of the low shelf, Hz.
pub const LOW_SHELF_HZ: f32 = 200.0;
/// Q of the mud cut.
pub const MUD_Q: f32 = 1.0;
/// Q of the presence boost.
pub const PRESENCE_Q: f32 = 0.8;
/// Corner of the air high shelf, Hz.
pub const AIR_HZ: f32 = 10_000.0;

/// Phone held to the ear: less proximity bass, gentle presence.
pub const EAR: VoiceProfile = VoiceProfile {
    hpf_hz: 100.0,
    low_shelf_db: -4.0,
    mud_hz: 300.0,
    mud_db: -2.0,
    presence_hz: 4_000.0,
    presence_db: 2.0,
    air_db: 0.0,
    denoise_atten_db: 20.0,
    leveler_max_db: 24.0,
    deesser_max_db: 6.0,
};

/// Phone in the hand (the default).
pub const HAND: VoiceProfile = VoiceProfile {
    hpf_hz: 80.0,
    low_shelf_db: 0.0,
    mud_hz: 300.0,
    mud_db: -3.0,
    presence_hz: 4_000.0,
    presence_db: 3.0,
    air_db: 1.5,
    denoise_atten_db: 25.0,
    leveler_max_db: 30.0,
    deesser_max_db: 8.0,
};

/// Phone lying on a table: cut the table resonance, more presence and gain.
pub const TABLE: VoiceProfile = VoiceProfile {
    hpf_hz: 80.0,
    low_shelf_db: 0.0,
    mud_hz: 250.0,
    mud_db: -4.0,
    presence_hz: 3_500.0,
    presence_db: 4.0,
    air_db: 2.0,
    denoise_atten_db: 30.0,
    leveler_max_db: 36.0,
    deesser_max_db: 6.0,
};

/// Speaker far from the phone: the most presence and gain.
pub const FAR: VoiceProfile = VoiceProfile {
    hpf_hz: 90.0,
    low_shelf_db: 1.0,
    mud_hz: 300.0,
    mud_db: -3.0,
    presence_hz: 3_500.0,
    presence_db: 5.0,
    air_db: 2.0,
    denoise_atten_db: 30.0,
    leveler_max_db: 36.0,
    deesser_max_db: 4.0,
};

/// [`HAND`] with every EQ gain at 0 dB (the high-pass stays): for tests.
pub const FLAT: VoiceProfile = VoiceProfile {
    low_shelf_db: 0.0,
    mud_db: 0.0,
    presence_db: 0.0,
    air_db: 0.0,
    ..HAND
};

/// The numbers of profile `id`.
pub fn profile(id: ProfileId) -> VoiceProfile {
    match id {
        ProfileId::Ear => EAR,
        ProfileId::Hand => HAND,
        ProfileId::Table => TABLE,
        ProfileId::Far => FAR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_values_round_trip() {
        for id in [
            ProfileId::Ear,
            ProfileId::Hand,
            ProfileId::Table,
            ProfileId::Far,
        ] {
            assert_eq!(ProfileId::from_u8(id as u8), Some(id));
        }
        assert_eq!(ProfileId::Ear as u8, 0);
        assert_eq!(ProfileId::Hand as u8, 1);
        assert_eq!(ProfileId::Table as u8, 2);
        assert_eq!(ProfileId::Far as u8, 3);
        assert_eq!(ProfileId::from_u8(4), None);
        assert_eq!(ProfileId::from_u8(255), None);
    }

    #[test]
    fn table_values() {
        assert_eq!(profile(ProfileId::Hand), HAND);
        assert_eq!(profile(ProfileId::Ear).hpf_hz, 100.0);
        assert_eq!(profile(ProfileId::Table).mud_hz, 250.0);
        assert_eq!(profile(ProfileId::Far).presence_db, 5.0);
        assert_eq!(FLAT.hpf_hz, HAND.hpf_hz);
        assert_eq!(FLAT.denoise_atten_db, HAND.denoise_atten_db);
        assert_eq!(
            [
                FLAT.low_shelf_db,
                FLAT.mud_db,
                FLAT.presence_db,
                FLAT.air_db
            ],
            [0.0; 4]
        );
    }
}
