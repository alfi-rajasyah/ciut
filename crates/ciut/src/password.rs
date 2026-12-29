use std::{
    cell::{OnceCell, RefCell},
    collections::VecDeque,
    io::{self, IsTerminal},
    path::Path,
};

use ciut_core::{
    Error, FileKind,
    pdf::{Password, needs_password},
};

use crate::run::printable;

/// Where the passwords of PDFs come from. They are never arguments, because other programs and
/// the history of the shell can see those.
#[derive(clap::Args)]
pub struct Passwords {
    /// Read the passwords of PDFs from standard input: one line for each PDF that needs one, or
    /// one line for all
    #[arg(long)]
    password_stdin: bool,

    #[arg(skip)]
    lines: OnceCell<RefCell<VecDeque<String>>>,
}

impl Passwords {
    /// Asks for the password of `path` if it is a PDF that needs one.
    pub fn get(&self, path: &Path) -> Result<Option<Password>, Error> {
        // The job reports all other problems with the file.
        if FileKind::from_path(path) != Some(FileKind::Pdf)
            || !needs_password(path).unwrap_or(false)
        {
            return Ok(None);
        }
        let text = if self.password_stdin {
            self.next_line()?
        } else if io::stdin().is_terminal() {
            let name = printable(&path.to_string_lossy());
            rpassword::prompt_password(format!("Password for {name}: "))?
        } else {
            return Err(Error::PasswordRequired);
        };
        Ok(Some(Password::new(text)))
    }

    /// The last line is for all remaining files.
    fn next_line(&self) -> Result<String, Error> {
        if self.lines.get().is_none() {
            let lines = io::stdin().lines().collect::<io::Result<_>>()?;
            let _ = self.lines.set(RefCell::new(lines));
        }
        let mut lines = self.lines.get_or_init(RefCell::default).borrow_mut();
        let line = if lines.len() > 1 {
            lines.pop_front()
        } else {
            lines.front().cloned()
        };
        line.ok_or(Error::PasswordRequired)
    }
}
