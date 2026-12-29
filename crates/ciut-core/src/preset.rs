use std::{fmt, str::FromStr};

/// How strongly to compress. Each engine maps a preset to its own settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Preset {
    /// Best quality, larger file.
    Light,
    #[default]
    Balanced,
    /// Smallest file, visible quality loss is possible.
    Max,
}

impl Preset {
    pub const ALL: [Self; 3] = [Self::Light, Self::Balanced, Self::Max];

    /// The name in the CLI and the configuration file.
    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Balanced => "balanced",
            Self::Max => "max",
        }
    }
}

impl fmt::Display for Preset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Preset {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.name().eq_ignore_ascii_case(text))
            .ok_or("expected light, balanced, or max")
    }
}
