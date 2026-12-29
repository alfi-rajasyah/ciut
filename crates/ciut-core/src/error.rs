use std::io;

use crate::{Tool, download::DownloadError};

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Why a job did not produce a result.
///
/// The messages are for the user and may contain details from the file. Logs must use
/// [`Error::code`] instead.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("cancelled")]
    Cancelled,
    #[error("{} is not installed. To install it: {}", .0.name(), .0.install_hint())]
    EngineMissing(Tool),
    /// The program is installed, but without this part.
    #[error("this FFmpeg cannot write {0}, install a full version of FFmpeg")]
    EncoderMissing(&'static str),
    #[error("this file type is not supported")]
    Unsupported,
    #[error("the file is damaged or not valid: {0}")]
    InvalidInput(String),
    #[error("the input is not a file")]
    NotAFile,
    #[error("the file needs a password")]
    PasswordRequired,
    #[error("the password is wrong")]
    WrongPassword,
    #[error("the options are not valid: {0}")]
    InvalidOptions(String),
    /// The caller can offer to save the smallest possible result instead.
    #[error("the target size is not possible, the smallest result is {}", crate::format_size(*.smallest))]
    TargetNotReached { smallest: u64 },
    #[error("the output file already exists")]
    OutputExists,
    #[error("the original file changed while it was processed, so it was not replaced")]
    InputChanged,
    #[error(transparent)]
    Download(#[from] DownloadError),
    #[error("processing failed: {0}")]
    Failed(String),
    #[error("processing stopped because of a bug in Ciut")]
    Crashed,
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl Error {
    /// A stable name for logs and JSON output. It never contains file names or content.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::EngineMissing(_) => "engine_missing",
            Self::EncoderMissing(_) => "encoder_missing",
            Self::Unsupported => "unsupported",
            Self::InvalidInput(_) => "invalid_input",
            Self::NotAFile => "not_a_file",
            Self::PasswordRequired => "password_required",
            Self::WrongPassword => "wrong_password",
            Self::InvalidOptions(_) => "invalid_options",
            Self::TargetNotReached { .. } => "target_not_reached",
            Self::OutputExists => "output_exists",
            Self::InputChanged => "input_changed",
            Self::Download(error) => error.code(),
            Self::Failed(_) => "failed",
            Self::Crashed => "crashed",
            Self::Io(_) => "io",
        }
    }
}
