use std::path::Path;

/// The kind of a file, which decides the actions Ciut offers for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Pdf,
    Image,
    Video,
    Audio,
}

impl FileKind {
    /// Guesses the kind from the file extension. Engines must still validate the content.
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "pdf" => Self::Pdf,
            "jpg" | "jpeg" | "png" | "webp" | "avif" | "bmp" | "tif" | "tiff" => Self::Image,
            "mp4" | "mkv" | "webm" | "mov" => Self::Video,
            "mp3" | "aac" | "m4a" | "opus" | "ogg" | "wav" | "flac" => Self::Audio,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_kind_from_extension() {
        let kind = |name: &str| FileKind::from_path(Path::new(name));
        assert_eq!(kind("contract.pdf"), Some(FileKind::Pdf));
        assert_eq!(kind("photos/IMG_01.JPG"), Some(FileKind::Image));
        assert_eq!(kind("demo.v2.mkv"), Some(FileKind::Video));
        assert_eq!(kind("song.opus"), Some(FileKind::Audio));
        assert_eq!(kind("notes.txt"), None);
        assert_eq!(kind("README"), None);
    }
}
