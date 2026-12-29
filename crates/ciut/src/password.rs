use std::{
    cell::{OnceCell, RefCell},
    collections::VecDeque,
    io::{self, IsTerminal},
    path::Path,
};

use ciut_core::{
    Error, FileKind,
    pdf::{Password, has_password, needs_password},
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
    pub fn new(password_stdin: bool) -> Self {
        Self {
            password_stdin,
            lines: OnceCell::new(),
        }
    }

    /// Lets the user choose a new password. On the terminal this asks twice, because a typing
    /// mistake would lock the user out.
    pub fn choose(&self, name: &str) -> Result<Password, Error> {
        let invalid = |text: &str| Error::InvalidOptions(text.into());
        let text = if self.password_stdin {
            let line = self.lines()?.borrow_mut().pop_front();
            line.ok_or_else(|| invalid("standard input has too few passwords"))?
        } else if io::stdin().is_terminal() {
            let text = rpassword::prompt_password(format!("{name}: "))?;
            if rpassword::prompt_password(format!("{name} again: "))? != text {
                return Err(invalid("the passwords are not the same"));
            }
            text
        } else {
            return Err(invalid("use --password-stdin to give the password"));
        };
        if text.is_empty() {
            return Err(invalid("the password is empty"));
        }
        Ok(Password::new(text))
    }

    /// Asks for the password of `path` if it is a PDF that needs one to open.
    pub fn get(&self, path: &Path) -> Result<Option<Password>, Error> {
        // The job reports all other problems with the file.
        if FileKind::from_path(path) != Some(FileKind::Pdf)
            || !needs_password(path).unwrap_or(false)
        {
            return Ok(None);
        }
        self.ask(path).map(Some)
    }

    /// Asks for the password of `path` if it has one, also if it opens without it. Needed to
    /// change or remove the password.
    pub fn get_to_change(&self, path: &Path) -> Result<Option<Password>, Error> {
        if has_password(path)? {
            self.ask(path).map(Some)
        } else {
            Ok(None)
        }
    }

    fn ask(&self, path: &Path) -> Result<Password, Error> {
        let text = if self.password_stdin {
            self.next_line()?
        } else if io::stdin().is_terminal() {
            let name = printable(&path.to_string_lossy());
            rpassword::prompt_password(format!("Password for {name}: "))?
        } else {
            return Err(Error::PasswordRequired);
        };
        Ok(Password::new(text))
    }

    /// The last line is for all remaining files.
    fn next_line(&self) -> Result<String, Error> {
        let mut lines = self.lines()?.borrow_mut();
        let line = if lines.len() > 1 {
            lines.pop_front()
        } else {
            lines.front().cloned()
        };
        line.ok_or(Error::PasswordRequired)
    }

    fn lines(&self) -> Result<&RefCell<VecDeque<String>>, Error> {
        if self.lines.get().is_none() {
            let lines = io::stdin().lines().collect::<io::Result<_>>()?;
            let _ = self.lines.set(RefCell::new(lines));
        }
        Ok(self.lines.get_or_init(RefCell::default))
    }
}
