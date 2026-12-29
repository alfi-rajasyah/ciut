use crate::Preset;

/// What a compress job aims for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Preset(Preset),
    /// Changes nothing that anyone could see or hear. Not every format can do this.
    Lossless,
    /// The best quality that fits in `bytes`.
    Target {
        bytes: u64,
        /// If even the lowest acceptable quality does not fit, save that result instead of
        /// failing with [`Error::TargetNotReached`](crate::Error::TargetNotReached).
        keep_smallest: bool,
    },
}

impl Default for Mode {
    fn default() -> Self {
        Self::Preset(Preset::default())
    }
}

impl From<Preset> for Mode {
    fn from(preset: Preset) -> Self {
        Self::Preset(preset)
    }
}
