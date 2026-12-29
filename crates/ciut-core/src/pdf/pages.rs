use std::str::FromStr;

use crate::{Error, Result};

/// Pages in a row, counted from 1. If `to` is lower than `from`, the order is reversed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRange {
    pub from: u32,
    /// `None` means the last page.
    pub to: Option<u32>,
}

/// A choice of pages, such as `1-3, 8, 10-`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pages(pub Vec<PageRange>);

impl PageRange {
    pub const fn page(number: u32) -> Self {
        Self {
            from: number,
            to: Some(number),
        }
    }

    /// First and last page for a PDF with `count` pages.
    pub(super) fn ends(self, count: u32) -> Result<(u32, u32)> {
        let ends = (self.from, self.to.unwrap_or(count));
        for page in [ends.0, ends.1] {
            if page == 0 || page > count {
                return Err(Error::InvalidOptions(format!(
                    "page {page} does not exist, the PDF has {count} pages"
                )));
            }
        }
        Ok(ends)
    }

    /// Page indexes, counted from 0.
    pub(super) fn indexes(self, count: u32) -> Result<Vec<usize>> {
        let (from, to) = self.ends(count)?;
        let pages = (from.min(to)..=from.max(to)).map(|page| page as usize - 1);
        Ok(if from <= to {
            pages.collect()
        } else {
            pages.rev().collect()
        })
    }
}

impl Pages {
    /// Page indexes in the chosen order, counted from 0.
    pub(super) fn indexes(&self, count: u32) -> Result<Vec<usize>> {
        let mut indexes = Vec::new();
        for range in &self.0 {
            indexes.extend(range.indexes(count)?);
        }
        Ok(indexes)
    }
}

impl From<Vec<u32>> for Pages {
    fn from(numbers: Vec<u32>) -> Self {
        Self(numbers.into_iter().map(PageRange::page).collect())
    }
}

/// Reads page numbers and ranges with commas between them. `4-` goes to the last page, and `-4`
/// starts at the first page.
impl FromStr for Pages {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let number = |text: &str| match text.trim().parse() {
            Ok(number) if number > 0 => Ok(number),
            _ => Err(Error::InvalidOptions(
                "write pages like 1-3,8,10-".to_owned(),
            )),
        };
        let range = |part: &str| {
            let Some((from, to)) = part.split_once('-') else {
                return number(part).map(PageRange::page);
            };
            let (from, to) = (from.trim(), to.trim());
            Ok(PageRange {
                from: if from.is_empty() && !to.is_empty() {
                    1
                } else {
                    number(from)?
                },
                to: (!to.is_empty()).then(|| number(to)).transpose()?,
            })
        };
        text.split(',').map(range).collect::<Result<_>>().map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ranges() {
        let indexes = |text: &str| text.parse::<Pages>().unwrap().indexes(10).unwrap();
        assert_eq!(indexes("1-3, 8,10-"), [0, 1, 2, 7, 9]);
        assert_eq!(indexes("-2,9-"), [0, 1, 8, 9]);
        assert_eq!(indexes("3-1,1"), [2, 1, 0, 0]);
    }

    #[test]
    fn refuses_other_text() {
        for text in ["", "0", "-", "a", "1,,2", "1-2-3", "1.5", "-0"] {
            assert!(text.parse::<Pages>().is_err(), "{text}");
        }
        for text in ["11", "1-11", "11-"] {
            assert!(text.parse::<Pages>().unwrap().indexes(10).is_err());
        }
    }
}
