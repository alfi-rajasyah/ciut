use ciut_core::{Mode, Preset, parse_size};

/// The arguments that decide between size and quality.
#[derive(clap::Args)]
pub struct Quality {
    /// light, balanced, or max
    #[arg(short, long)]
    preset: Option<Preset>,

    /// Lose nothing, for formats such as PNG and WebP
    #[arg(long, conflicts_with = "preset")]
    lossless: bool,

    /// Largest size of each result, such as 200KB or 2MB
    #[arg(
        long,
        value_name = "SIZE",
        value_parser = parse_size,
        conflicts_with_all = ["preset", "lossless"]
    )]
    target: Option<u64>,

    /// If the target size is not possible, save the smallest possible result
    #[arg(long, requires = "target")]
    keep_smallest: bool,
}

impl Quality {
    /// `None` if the user did not choose anything.
    pub fn mode(&self) -> Option<Mode> {
        if let Some(bytes) = self.target {
            Some(Mode::Target {
                bytes,
                keep_smallest: self.keep_smallest,
            })
        } else if self.lossless {
            Some(Mode::Lossless)
        } else {
            self.preset.map(Mode::Preset)
        }
    }
}
