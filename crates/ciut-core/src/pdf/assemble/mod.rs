//! Builds a document from chosen pages of one or more documents.
//!
//! The first document stays the base, so its properties, tags, and settings survive.

mod append;
mod links;
mod remove;
mod tree;

use std::collections::HashSet;

use qpdf::{QPdf, QPdfDictionary, QPdfObjectLike, QPdfScalar};

use self::links::is_name;
use super::{
    document::error,
    object::{as_dict, as_number, dict},
};
use crate::{Error, Result};

/// A page of the result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pick {
    /// Index of the page before the change.
    pub(super) page: usize,
    /// Degrees to turn it clockwise, a multiple of 90.
    pub(super) turn: i32,
}

/// Adds all pages of `others` after those of `pdf`.
pub(super) fn merge(pdf: &QPdf, others: &[QPdf]) -> Result<()> {
    let mut pages = flatten(pdf).map_err(error)?;
    for other in others {
        pages.extend(append::append(pdf, other)?);
    }
    write_pages(pdf, &pages)
}

/// Makes `picks` the pages of the document.
pub(super) fn arrange(pdf: &QPdf, picks: &[Pick]) -> Result<()> {
    let pages = flatten(pdf).map_err(error)?;
    let kept: HashSet<usize> = picks.iter().map(|pick| pick.page).collect();
    let (alive, dead): (Vec<_>, Vec<_>) = pages
        .iter()
        .enumerate()
        .partition(|(index, _)| kept.contains(index));
    if !dead.is_empty() {
        let [alive, dead] =
            [alive, dead].map(|list| list.into_iter().map(|(_, page)| page).collect::<Vec<_>>());
        remove::remove(pdf, &root(pdf)?, &alive, &dead)?;
    }

    let mut used = HashSet::new();
    let result: Vec<QPdfDictionary> = picks
        .iter()
        .map(|pick| {
            let page = &pages[pick.page];
            let page = if used.insert(pick.page) {
                page.as_object().clone().into()
            } else {
                duplicate(pdf, page)
            };
            (page, pick.turn)
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|(page, turn): (QPdfDictionary, i32)| {
            if turn != 0 {
                let old = page.get("/Rotate").and_then(as_number).unwrap_or(0.0) as i64;
                let new = (old + i64::from(turn)).rem_euclid(360);
                page.set("/Rotate", pdf.new_integer(new));
            }
            page
        })
        .collect();
    let same = picks.iter().map(|pick| pick.page).eq(0..pages.len());
    if same {
        // The page tree and the page labels can stay.
        return Ok(());
    }
    write_pages(pdf, &result)
}

fn root(pdf: &QPdf) -> Result<QPdfDictionary> {
    pdf.get_root()
        .ok_or_else(|| Error::InvalidInput("the PDF has no catalog".into()))
}

fn write_pages(pdf: &QPdf, pages: &[QPdfDictionary]) -> Result<()> {
    let root = root(pdf)?;
    let tree = pdf.new_dictionary_from([("/Type", pdf.new_name("/Pages"))]);
    let tree: QPdfDictionary = tree.into_indirect().into();
    let children = pdf.new_array();
    for page in pages {
        page.set("/Parent", &tree);
        children.push(page);
    }
    let count: QPdfScalar = pdf.new_integer(pages.len() as i64);
    tree.set("/Count", count);
    tree.set("/Kids", children);
    root.set("/Pages", tree);
    // They number the pages in the old order.
    root.remove("/PageLabels");
    Ok(())
}

/// Copies what a page inherits from the page tree to the page itself, and returns all pages.
fn flatten(pdf: &QPdf) -> qpdf::Result<Vec<QPdfDictionary>> {
    let pages = pdf.get_pages()?;
    for page in &pages {
        for key in ["/Resources", "/MediaBox", "/CropBox", "/Rotate"] {
            if page.has(key) {
                continue;
            }
            let mut parent = dict(page, "/Parent");
            for _ in 0..64 {
                let Some(node) = parent else {
                    break;
                };
                if let Some(value) = node.get(key) {
                    let shared = if as_dict(value.clone()).is_some() && !value.is_indirect() {
                        // Otherwise the file would get a copy for each page.
                        let shared = value.into_indirect();
                        node.set(key, &shared);
                        shared
                    } else {
                        value
                    };
                    page.set(key, shared);
                    break;
                }
                parent = dict(&node, "/Parent");
            }
        }
    }
    Ok(pages)
}

/// A second copy of a page. It shares the content, but not the form fields.
fn duplicate(pdf: &QPdf, page: &QPdfDictionary) -> QPdfDictionary {
    let shallow = |old: &QPdfDictionary| -> QPdfDictionary {
        let new = pdf.new_dictionary();
        for key in old.keys() {
            if let Some(value) = old.get(&key) {
                new.set(&key, value);
            }
        }
        new.into_indirect().into()
    };
    let copy = shallow(page);
    copy.remove("/StructParents");
    let old = links::annotations(page);
    if !old.is_empty() {
        let annotations = pdf.new_array();
        for annotation in old {
            if is_name(annotation.get("/Subtype"), "/Widget") {
                continue;
            }
            let annotation = shallow(&annotation);
            annotation.remove("/StructParent");
            annotation.set("/P", &copy);
            annotations.push(annotation);
        }
        copy.set("/Annots", annotations);
    }
    copy
}
