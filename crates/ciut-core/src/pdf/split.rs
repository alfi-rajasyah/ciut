use std::{
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
};

use super::{
    Pages, Password,
    assemble::{self, Pick},
    document::{check, error, is_clean, open, warn_about, warn_about_damage, write, writer},
};
use crate::{Context, Destination, Error, Job, OutputFile, Result, Task};

/// Where to cut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SplitBy {
    /// One file for each range.
    Ranges(Pages),
    /// Files with this many pages. The last one may have fewer.
    Every(u32),
}

/// Makes several PDFs from one.
#[derive(Clone, Debug)]
pub struct Split {
    pub by: SplitBy,
    /// Needed only if the PDF does not open without one. The results keep the password.
    pub password: Option<Password>,
}

struct Part {
    name: String,
    pages: Vec<usize>,
}

impl Split {
    pub fn job(self, input: PathBuf, destination: Destination) -> Job {
        Job::new(self, vec![input], destination)
    }

    fn parts(&self, count: u32) -> Result<Vec<Part>> {
        let ranges = match &self.by {
            SplitBy::Ranges(pages) => pages
                .0
                .iter()
                .map(|range| Ok((range.ends(count)?, range.indexes(count)?)))
                .collect::<Result<Vec<_>>>()?,
            SplitBy::Every(0) => Vec::new(),
            SplitBy::Every(size) => (1..=count)
                .step_by(*size as usize)
                .map(|from| {
                    let to = from.saturating_add(size - 1).min(count);
                    ((from, to), (from as usize - 1..to as usize).collect())
                })
                .collect(),
        };
        if ranges.is_empty() {
            return Err(Error::InvalidOptions("choose where to split".into()));
        }
        // Zeros in front keep the files in order in a folder.
        let width = count.to_string().len();
        let part = |((from, to), pages)| Part {
            name: if from == to {
                format!("page-{from:0width$}")
            } else {
                format!("pages-{from:0width$}-{to:0width$}")
            },
            pages,
        };
        Ok(ranges.into_iter().map(part).collect())
    }

    /// Returns whether the file is free of damage.
    fn write_part(
        &self,
        cx: &Context<'_>,
        input: &Path,
        part: &Part,
        input_is_clean: &OnceLock<bool>,
    ) -> Result<(OutputFile, bool)> {
        cx.check_cancelled()?;
        let password = self.password.as_ref();
        let pdf = open(input, password)?;
        let picks: Vec<Pick> = part
            .pages
            .iter()
            .map(|&page| Pick { page, turn: 0 })
            .collect();
        assemble::arrange(&pdf, &picks)?;
        let mut output = write(cx, &writer(&pdf), cx.create(&part.name, "pdf")?)?;
        output.close();
        let clean = check(&output, password, picks.len(), || {
            *input_is_clean
                .get_or_init(|| open(input, password).is_ok_and(|input| is_clean(&input)))
        })?;
        Ok((output, clean))
    }
}

impl Task for Split {
    fn run(&self, cx: &Context<'_>) -> Result<Vec<OutputFile>> {
        let input = cx.input()?;
        let parts = {
            let pdf = open(input, self.password.as_ref())?;
            let parts = self.parts(pdf.get_num_pages().map_err(error)?)?;
            warn_about(cx, &pdf);
            parts
        };

        let next = AtomicUsize::new(0);
        let done = AtomicUsize::new(0);
        let failed = AtomicBool::new(false);
        let input_is_clean = OnceLock::new();
        let work = || -> Result<Vec<(usize, OutputFile, bool)>> {
            let mut files = Vec::new();
            while !failed.load(Ordering::Relaxed) {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(part) = parts.get(index) else {
                    break;
                };
                match self.write_part(cx, input, part, &input_is_clean) {
                    Ok((file, clean)) => files.push((index, file, clean)),
                    Err(error) => {
                        failed.store(true, Ordering::Relaxed);
                        return Err(error);
                    }
                }
                let done = done.fetch_add(1, Ordering::Relaxed) + 1;
                cx.progress(done as f32 / parts.len() as f32);
            }
            Ok(files)
        };
        let threads = thread::available_parallelism()
            .map_or(1, NonZeroUsize::get)
            .min(8)
            .min(parts.len());
        let results: Vec<_> = thread::scope(|scope| {
            let running: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
            running.into_iter().map(|thread| thread.join()).collect()
        });
        let mut files = Vec::with_capacity(parts.len());
        for result in results {
            files.extend(result.unwrap_or(Err(Error::Crashed))?);
        }
        files.sort_unstable_by_key(|(index, ..)| *index);
        if files.iter().any(|(.., clean)| !clean) {
            warn_about_damage(cx);
        }
        Ok(files.into_iter().map(|(_, file, _)| file).collect())
    }
}
