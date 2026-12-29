use std::{collections::HashSet, path::PathBuf};

use super::{
    Pages, Password,
    assemble::{self, Pick},
    document::{error, is_clean, open, verify, warn_about, write, writer},
};
use crate::{Context, Destination, Error, Job, OutputFile, Result, Task};

/// A change of the pages. Page numbers always mean the pages of the original file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Delete(Pages),
    /// Keeps only these pages, in this order. This extracts and reorders pages. A page that is
    /// in the list twice appears twice.
    Keep(Pages),
    /// Turns pages clockwise by a multiple of 90 degrees.
    Rotate(Pages, i32),
}

/// Deletes, extracts, reorders, and rotates pages.
#[derive(Clone, Debug, Default)]
pub struct Organize {
    pub edits: Vec<Edit>,
    /// Needed only if the PDF does not open without one. The result keeps the password.
    pub password: Option<Password>,
}

impl Organize {
    pub fn job(self, input: PathBuf, destination: Destination) -> Job {
        Job::new(self, vec![input], destination)
    }

    fn picks(&self, count: u32) -> Result<Vec<Pick>> {
        let mut picks: Vec<Pick> = (0..count as usize)
            .map(|page| Pick { page, turn: 0 })
            .collect();
        for edit in &self.edits {
            match edit {
                Edit::Delete(pages) => {
                    let pages: HashSet<_> = pages.indexes(count)?.into_iter().collect();
                    picks.retain(|pick| !pages.contains(&pick.page));
                }
                Edit::Keep(pages) => {
                    let mut turns = vec![None; count as usize];
                    for pick in &picks {
                        turns[pick.page] = Some(pick.turn);
                    }
                    let pages = pages.indexes(count)?.into_iter();
                    picks = pages
                        .filter_map(|page| turns[page].map(|turn| Pick { page, turn }))
                        .collect();
                }
                Edit::Rotate(pages, turn) => {
                    if turn % 90 != 0 {
                        return Err(Error::InvalidOptions(
                            "the angle must be a multiple of 90".into(),
                        ));
                    }
                    let pages: HashSet<_> = pages.indexes(count)?.into_iter().collect();
                    for pick in picks.iter_mut().filter(|pick| pages.contains(&pick.page)) {
                        pick.turn = (pick.turn + turn % 360) % 360;
                    }
                }
            }
        }
        if picks.is_empty() {
            return Err(Error::InvalidOptions("no page is left".into()));
        }
        Ok(picks)
    }
}

impl Task for Organize {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let input = cx.input()?;
        let pdf = open(input, self.password.as_ref())?;
        let picks = self.picks(pdf.get_num_pages().map_err(error)?)?;
        let output = cx.create("edited", "pdf")?;
        warn_about(cx, &pdf);
        assemble::arrange(&pdf, &picks)?;
        cx.progress(0.5);
        let output = write(cx, &writer(&pdf), output)?;
        cx.progress(0.8);
        verify(cx, &output, self.password.as_ref(), picks.len(), || {
            open(input, self.password.as_ref()).is_ok_and(|input| is_clean(&input))
        })?;
        cx.progress(1.0);
        Ok(vec![output])
    }
}
