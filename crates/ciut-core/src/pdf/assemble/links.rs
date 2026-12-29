//! Links and bookmarks, and the pages they lead to.

use std::collections::{HashMap, HashSet};

use qpdf::{QPdf, QPdfArray, QPdfDictionary, QPdfObject, QPdfObjectLike, QPdfObjectType as Type};

use super::super::object::{array, as_array, as_dict, as_name, dict, integer, name};
use super::tree;

/// Deeper bookmarks are dropped. No real document gets close to this.
const MAX_DEPTH: usize = 64;

/// Destinations with a name, which links can use instead of a page.
pub(super) struct Destinations {
    strings: HashMap<Vec<u8>, QPdfObject>,
    /// The form of PDF 1.1.
    names: Option<QPdfDictionary>,
}

impl Destinations {
    pub(super) fn read(root: &QPdfDictionary) -> Self {
        let tree = dict(root, "/Names").and_then(|names| dict(&names, "/Dests"));
        Self {
            strings: tree
                .map(tree::names)
                .unwrap_or_default()
                .into_iter()
                .collect(),
            names: dict(root, "/Dests"),
        }
    }

    /// The explicit form of a destination: an array that starts with a page.
    pub(super) fn resolve(&self, destination: QPdfObject) -> Option<QPdfArray> {
        let explicit = match destination.get_type() {
            Type::String => self.strings.get(&destination.as_binary_string())?.clone(),
            Type::Name => self.names.as_ref()?.get(&destination.as_name())?,
            _ => destination,
        };
        match as_dict(explicit.clone()) {
            Some(wrapper) => array(&wrapper, "/D"),
            None => as_array(explicit),
        }
    }

    /// Where a link, a bookmark, or an action of the document leads to in the same document.
    fn of(&self, source: &QPdfDictionary) -> Option<QPdfArray> {
        self.resolve(source.get("/Dest").or_else(|| {
            let action = dict(source, "/A")?;
            (name(&action, "/S")? == "/GoTo").then(|| action.get("/D"))?
        })?)
    }

    /// Object ID of the page that `source` leads to.
    pub(super) fn page(&self, source: &QPdfDictionary) -> Option<u32> {
        page_of(&self.of(source)?)
    }

    /// Replaces the page in the destination by its index, for a copy to another document.
    pub(super) fn detach(&self, pdf: &QPdf, source: &QPdfDictionary, pages: &HashMap<u32, usize>) {
        let Some(destination) = self.of(source) else {
            return;
        };
        let index = page_of(&destination).and_then(|page| pages.get(&page));
        let Some(index) = index else {
            return;
        };
        let detached = pdf.new_array_from([pdf.new_integer(*index as i64).into()]);
        for item in destination.iter().skip(1) {
            detached.push(item);
        }
        source.remove("/A");
        source.set("/Dest", detached);
    }
}

pub(super) fn page_of(destination: &QPdfArray) -> Option<u32> {
    let page = destination.get(0)?;
    page.is_indirect().then(|| page.get_id())
}

/// Undoes [`Destinations::detach`] with the copies of the pages.
pub(super) fn attach(source: &QPdfDictionary, pages: &[QPdfDictionary]) {
    if let Some(mut destination) = array(source, "/Dest")
        && let Some(index) = destination
            .get(0)
            .filter(|page| page.get_type() == Type::Integer)
        && let Some(page) = pages.get(qpdf::QPdfScalar::from(index).as_u64() as usize)
    {
        destination.set(0, page);
    }
}

pub(super) fn annotations(page: &QPdfDictionary) -> Vec<QPdfDictionary> {
    let list = array(page, "/Annots");
    list.iter()
        .flat_map(|list| list.iter())
        .filter_map(as_dict)
        .collect()
}

pub(super) struct Bookmark {
    pub(super) item: QPdfDictionary,
    children: Vec<Bookmark>,
    open: bool,
}

/// Reads all bookmarks into new objects without links between them.
pub(super) fn read_bookmarks(pdf: &QPdf, root: &QPdfDictionary) -> Vec<Bookmark> {
    let Some(outlines) = dict(root, "/Outlines") else {
        return Vec::new();
    };
    read_children(pdf, &outlines, &mut HashSet::new(), 0)
}

fn read_children(
    pdf: &QPdf,
    parent: &QPdfDictionary,
    seen: &mut HashSet<u32>,
    depth: usize,
) -> Vec<Bookmark> {
    let mut bookmarks = Vec::new();
    let mut next = dict(parent, "/First").filter(|_| depth < MAX_DEPTH);
    while let Some(old) = next {
        // A damaged file may contain a loop.
        if !seen.insert(old.get_id()) {
            break;
        }
        let item = pdf.new_dictionary();
        for key in ["/Title", "/Dest", "/A", "/C", "/F"] {
            if let Some(value) = old.get(key) {
                item.set(key, value);
            }
        }
        bookmarks.push(Bookmark {
            item: item.into_indirect().into(),
            children: read_children(pdf, &old, seen, depth + 1),
            open: integer(&old, "/Count").is_some_and(|count| count > 0),
        });
        next = dict(&old, "/Next");
    }
    bookmarks
}

impl Bookmark {
    pub(super) fn each(bookmarks: &[Self], visit: &mut impl FnMut(&QPdfDictionary)) {
        for bookmark in bookmarks {
            visit(&bookmark.item);
            Self::each(&bookmark.children, visit);
        }
    }

    /// Moves bookmarks to another document.
    pub(super) fn copy_to(self, pdf: &QPdf) -> Self {
        Self {
            item: pdf.copy_from_foreign(&self.item).into(),
            children: self
                .children
                .into_iter()
                .map(|child| child.copy_to(pdf))
                .collect(),
            open: self.open,
        }
    }

    /// Drops bookmarks for which `is_dead` holds, unless they contain others.
    pub(super) fn prune(bookmarks: &mut Vec<Self>, is_dead: &impl Fn(&QPdfDictionary) -> bool) {
        bookmarks.retain_mut(|bookmark| {
            Self::prune(&mut bookmark.children, is_dead);
            if !is_dead(&bookmark.item) {
                return true;
            }
            bookmark.item.remove("/Dest");
            bookmark.item.remove("/A");
            !bookmark.children.is_empty()
        });
    }
}

pub(super) fn write_bookmarks(pdf: &QPdf, root: &QPdfDictionary, bookmarks: &[Bookmark]) {
    if bookmarks.is_empty() {
        root.remove("/Outlines");
        return;
    }
    let outlines = pdf.new_dictionary_from([("/Type", pdf.new_name("/Outlines"))]);
    let outlines: QPdfDictionary = outlines.into_indirect().into();
    let count = write_children(pdf, &outlines, bookmarks);
    outlines.set("/Count", pdf.new_integer(count));
    root.set("/Outlines", outlines);
}

/// Returns how many bookmarks show when the parent is open.
fn write_children(pdf: &QPdf, parent: &QPdfDictionary, bookmarks: &[Bookmark]) -> i64 {
    let mut shown = 0;
    for (at, bookmark) in bookmarks.iter().enumerate() {
        let item = &bookmark.item;
        item.set("/Parent", parent);
        if at > 0 {
            item.set("/Prev", &bookmarks[at - 1].item);
        }
        if let Some(next) = bookmarks.get(at + 1) {
            item.set("/Next", &next.item);
        }
        let inside = write_children(pdf, item, &bookmark.children);
        if inside > 0 {
            let count = if bookmark.open { inside } else { -inside };
            item.set("/Count", pdf.new_integer(count));
        }
        shown += 1 + if bookmark.open { inside } else { 0 };
    }
    if let [first, .., last] | [first @ last] = bookmarks {
        parent.set("/First", &first.item);
        parent.set("/Last", &last.item);
    }
    shown
}

/// The text of a name, for `/S` and similar keys of an object that may have another type.
pub(super) fn is_name(object: Option<QPdfObject>, expected: &str) -> bool {
    object.and_then(|object| as_name(&object)).as_deref() == Some(expected)
}
