//! The noise-floor tracker behind the chain's energy gates (§5 steps 4 and 5).

/// Frames per block of the noise-floor tracker (100 ms).
const FLOOR_BLOCK: u32 = 10;
/// Blocks the noise floor is the minimum of (2 s).
const FLOOR_BLOCKS: usize = 20;
/// Frame energies below this (-100 dBFS, input-referred) are digital silence for the floor.
const SILENT_MS: f64 = 1e-10;

/// An energy gate: RNNoise's VAD fires on stationary noise (pink noise at -37 dBFS reads about
/// 0.99 within a second), so a frame's VAD is trusted only when the frame is at least a margin
/// above the noise floor, the lowest 10 ms frame energy of the last 2 s. Callers refer energies
/// to the leveler's input, so its gain does not move the floor. Speech dips (stop closures, gaps
/// between words) keep the floor low; stationary noise lifts it to its own level within 2 s and
/// then stops counting. Nothing counts before there is a quieter frame to compare with.
#[derive(Clone, Debug)]
pub(crate) struct NoiseFloor {
    /// Minimum frame energy of each completed block.
    mins: [f64; FLOOR_BLOCKS],
    head: usize,
    filled: usize,
    /// Minimum of the block in progress and its frame count.
    current: f64,
    frames: u32,
    /// Power ratio above the floor that a frame must reach.
    margin: f64,
}

impl NoiseFloor {
    /// A tracker whose gate opens `margin` (a power ratio) above the floor.
    pub(crate) fn new(margin: f64) -> Self {
        Self {
            mins: [0.0; FLOOR_BLOCKS],
            head: 0,
            filled: 0,
            current: f64::INFINITY,
            frames: 0,
            margin,
        }
    }

    /// Adds one frame's mean square `ms`; returns whether it is the margin above the floor.
    pub(crate) fn push(&mut self, ms: f64) -> bool {
        let ms = if ms.is_finite() { ms.max(0.0) } else { 0.0 };
        // Digital silence (a muted phone, a pause between synthetic syllables) says nothing
        // about the room: it neither sets the floor nor counts.
        let silent = ms < SILENT_MS;
        if !silent {
            self.current = self.current.min(ms);
        }
        let floor = self.mins[..self.filled]
            .iter()
            .fold(self.current, |m, &v| m.min(v));
        self.frames += 1;
        if self.frames == FLOOR_BLOCK {
            self.mins[self.head] = self.current;
            self.head = (self.head + 1) % FLOOR_BLOCKS;
            self.filled = (self.filled + 1).min(FLOOR_BLOCKS);
            self.current = f64::INFINITY;
            self.frames = 0;
        }
        !silent && ms >= floor * self.margin
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::new(self.margin);
    }
}
