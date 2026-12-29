use std::path::PathBuf;

use qpdf::QPdf;

use super::{
    Password, assemble,
    document::{error, is_clean, open, verify, warn_about, write, writer},
};
use crate::{Context, Destination, Error, Job, OutputFile, Result, Task};

/// Joins PDFs in the order of the inputs. Bookmarks, links, and form fields keep working.
///
/// The first file decides the properties of the result, such as the title and the password.
#[derive(Clone, Debug, Default)]
pub struct Merge {
    /// The password of each input. Missing entries mean that the file opens without one.
    pub passwords: Vec<Option<Password>>,
}

impl Merge {
    pub fn job(self, inputs: Vec<PathBuf>, destination: Destination) -> Job {
        Job::new(self, inputs, destination)
    }

    fn open(&self, cx: &Context<'_>) -> Result<Vec<QPdf>> {
        let open = |(index, path): (usize, &PathBuf)| {
            cx.check_cancelled()?;
            open(path, self.password(index))
        };
        cx.inputs().iter().enumerate().map(open).collect()
    }

    fn password(&self, index: usize) -> Option<&Password> {
        self.passwords.get(index)?.as_ref()
    }
}

impl Task for Merge {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        if cx.inputs().len() < 2 {
            return Err(Error::InvalidOptions("choose two or more PDFs".into()));
        }
        let output = cx.create("merged", "pdf")?;
        let mut pdfs = self.open(cx)?;
        let mut pages = 0;
        for pdf in &pdfs {
            warn_about(cx, pdf);
            pages += pdf.get_num_pages().map_err(error)? as usize;
        }
        let others = pdfs.split_off(1);
        let pdf = &pdfs[0];
        if !pdf.is_encrypted() && others.iter().any(|other| other.is_encrypted()) {
            cx.warn("The result has no password, because the first PDF has none.");
        }
        cx.progress(0.1);
        assemble::merge(pdf, &others)?;
        cx.progress(0.5);
        let output = write(cx, &writer(pdf), output)?;
        cx.progress(0.8);
        verify(cx, &output, self.password(0), pages, || {
            self.open(cx)
                .is_ok_and(|inputs| inputs.iter().all(is_clean))
        })?;
        cx.progress(1.0);
        Ok(vec![output])
    }
}
