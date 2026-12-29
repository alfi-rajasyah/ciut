use std::path::PathBuf;

use qpdf::{EncryptionParams, EncryptionParamsR6, PrintPermission};

use super::{
    Password,
    document::{error, is_clean, open, verify, warn_about, write, writer},
};
use crate::{Context, Destination, Error, Job, OutputFile, Result, Task};

/// Longer passwords are cut off by the file format, which would hide a typing mistake.
const MAX_PASSWORD_BYTES: usize = 127;

/// Adds a password, with AES-256 encryption. This also changes the password of a PDF that has
/// one.
#[derive(Clone, Debug)]
pub struct Protect {
    /// Opens the PDF.
    pub password: Password,
    /// Opens the PDF without limits on printing and copying. If it is `None`, nobody can lift
    /// the limits, and only a program that ignores them can print or copy.
    pub owner_password: Option<Password>,
    pub allow_print: bool,
    pub allow_copy: bool,
    /// The present password, if the PDF has one.
    pub current: Option<Password>,
}

impl Protect {
    /// Allows printing and copying.
    pub fn new(password: Password) -> Self {
        Self {
            password,
            owner_password: None,
            allow_print: true,
            allow_copy: true,
            current: None,
        }
    }

    pub fn job(self, input: PathBuf, destination: Destination) -> Job {
        Job::new(self, vec![input], destination)
    }

    fn encryption(&self) -> Result<EncryptionParams> {
        let owner_password = match &self.owner_password {
            Some(password) if password == &self.password => {
                return Err(Error::InvalidOptions(
                    "the owner password must differ from the password".into(),
                ));
            }
            Some(password) => password.clone(),
            None => random_password()?,
        };
        for password in [&self.password, &owner_password] {
            let text = password.as_str();
            if text.is_empty() || text.contains('\0') {
                return Err(Error::InvalidOptions("the password is empty".into()));
            }
            if text.len() > MAX_PASSWORD_BYTES {
                return Err(Error::InvalidOptions(format!(
                    "the password is longer than {MAX_PASSWORD_BYTES} bytes"
                )));
            }
        }
        Ok(EncryptionParams::R6(EncryptionParamsR6 {
            user_password: self.password.as_str().into(),
            owner_password: owner_password.as_str().into(),
            allow_accessibility: true,
            allow_extract: self.allow_copy,
            allow_assemble: true,
            allow_annotate_and_form: true,
            allow_form_filling: true,
            allow_modify_other: true,
            allow_print: if self.allow_print {
                PrintPermission::Full
            } else {
                PrintPermission::None
            },
            encrypt_metadata: true,
        }))
    }
}

fn random_password() -> Result<Password> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes)
        .map_err(|_| Error::Failed("the system has no random numbers".into()))?;
    let text: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(Password::new(text))
}

impl Task for Protect {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let encryption = self.encryption()?;
        let output = cx.create("protected", "pdf")?;
        rewrite(
            cx,
            output,
            self.current.as_ref(),
            Some(encryption),
            Some(&self.password),
        )
    }
}

/// Removes the password. This needs the password: a PDF that opens without one, but has limits
/// on printing or copying, needs its owner password.
#[derive(Clone, Debug)]
pub struct Unlock {
    pub password: Password,
}

impl Unlock {
    pub fn job(self, input: PathBuf, destination: Destination) -> Job {
        Job::new(self, vec![input], destination)
    }
}

impl Task for Unlock {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let output = cx.create("unlocked", "pdf")?;
        if !open(cx.input()?, Some(&self.password))?.is_encrypted() {
            return Err(Error::InvalidOptions("the PDF has no password".into()));
        }
        rewrite(cx, output, Some(&self.password), None, None)
    }
}

/// Writes the same document with other encryption, or with none.
fn rewrite(
    cx: &Context<'_>,
    output: OutputFile,
    current: Option<&Password>,
    encryption: Option<EncryptionParams>,
    new: Option<&Password>,
) -> Result<Vec<OutputFile>> {
    let input = cx.input()?;
    let pdf = open(input, current)?;
    // Without this check, anyone could lift the limits on printing and copying.
    if pdf.is_encrypted() && current.is_none_or(|password| password.as_str().is_empty()) {
        return Err(Error::PasswordRequired);
    }
    warn_about(cx, &pdf);
    let pages = pdf.get_num_pages().map_err(error)? as usize;
    let mut writer = writer(&pdf);
    match encryption {
        Some(encryption) => writer.encryption_params(encryption),
        None => writer.preserve_encryption(false),
    };
    let output = write(cx, &writer, output)?;
    cx.progress(0.7);
    verify(cx, &output, new, pages, || {
        open(input, current).is_ok_and(|input| is_clean(&input))
    })?;
    cx.progress(1.0);
    Ok(vec![output])
}
