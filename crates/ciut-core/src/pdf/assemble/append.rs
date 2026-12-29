//! Adds all pages of one document to another.

use std::collections::{HashMap, HashSet};

use qpdf::{QPdf, QPdfArray, QPdfDictionary, QPdfObject, QPdfObjectLike, QPdfObjectType as Type};

use super::{
    flatten,
    links::{
        Bookmark, Destinations, annotations, attach, is_name, read_bookmarks, write_bookmarks,
    },
    tree,
};
use crate::{
    Result,
    pdf::{
        document::{error, objects},
        object::{array, as_dict, as_stream, boolean, dict},
    },
};

/// Adds the pages, bookmarks, form fields, layers, and attachments of `other` to `pdf`, and
/// returns the pages. The page tree does not have them yet. This changes `other`, which is only
/// in memory.
pub(super) fn append(pdf: &QPdf, other: &QPdf) -> Result<Vec<QPdfDictionary>> {
    let (Some(root), Some(other_root)) = (pdf.get_root(), other.get_root()) else {
        return Err(crate::Error::InvalidInput("the PDF has no catalog".into()));
    };
    let old_pages = flatten(other).map_err(error)?;
    let indexes: HashMap<u32, usize> = old_pages
        .iter()
        .enumerate()
        .map(|(index, page)| (page.get_id(), index))
        .collect();

    // The numbers of tags would clash with those of `pdf`.
    for (_, object) in objects(other) {
        let dictionary = as_stream(object.clone())
            .map(|stream| stream.get_dictionary())
            .or_else(|| as_dict(object));
        if let Some(dictionary) = dictionary {
            dictionary.remove("/StructParent");
            dictionary.remove("/StructParents");
        }
    }

    let destinations = Destinations::read(&other_root);
    for page in &old_pages {
        page.remove("/B");
        for annotation in annotations(page) {
            destinations.detach(other, &annotation, &indexes);
        }
    }
    let bookmarks = read_bookmarks(other, &other_root);
    Bookmark::each(&bookmarks, &mut |item| {
        destinations.detach(other, item, &indexes);
    });

    detach_fields(&root, other, &other_root);

    // qpdf copies everything that a page uses except other pages.
    let pages: Vec<QPdfDictionary> = old_pages
        .iter()
        .map(|page| pdf.copy_from_foreign(page).into())
        .collect();
    for page in &pages {
        for annotation in annotations(page) {
            attach(&annotation, &pages);
            if annotation.is_indirect() {
                annotation.set("/P", page);
            }
        }
    }

    if !bookmarks.is_empty() {
        let mut all = read_bookmarks(pdf, &root);
        let first_new = all.len();
        all.extend(bookmarks.into_iter().map(|bookmark| bookmark.copy_to(pdf)));
        Bookmark::each(&all[first_new..], &mut |item| attach(item, &pages));
        write_bookmarks(pdf, &root, &all);
    }
    append_form(pdf, &root, &other_root);
    append_layers(pdf, &root, &other_root);
    append_attachments(pdf, &root, &other_root);
    Ok(pages)
}

/// The top-level fields of a form.
fn fields(root: &QPdfDictionary) -> Vec<QPdfDictionary> {
    let fields = dict(root, "/AcroForm").and_then(|form| array(&form, "/Fields"));
    fields
        .iter()
        .flat_map(|fields| fields.iter())
        .filter(|field| field.is_indirect())
        .filter_map(as_dict)
        .collect()
}

/// Makes the fields of `other` independent of their form, with names that are free in the form
/// of `root`. Fields with the same name would share one value.
fn detach_fields(root: &QPdfDictionary, other: &QPdf, other_root: &QPdfDictionary) {
    let Some(form) = dict(other_root, "/AcroForm") else {
        return;
    };
    let name = |field: &QPdfDictionary| {
        let name = field.get("/T")?;
        (name.get_type() == Type::String).then(|| name.as_string())
    };
    let mut taken: HashSet<String> = fields(root).iter().filter_map(name).collect();
    for field in fields(other_root) {
        for key in ["/DA", "/Q"] {
            if let Some(value) = form.get(key).filter(|_| !field.has(key)) {
                field.set(key, value);
            }
        }
        let Some(name) = name(&field) else {
            continue;
        };
        let mut free = name.clone();
        let mut number = 1;
        while taken.contains(&free) {
            number += 1;
            free = format!("{name}-{number}");
        }
        if free != name {
            field.set("/T", other.new_utf8_string(&free));
        }
        taken.insert(free);
    }
}

fn append_form(pdf: &QPdf, root: &QPdfDictionary, other_root: &QPdfDictionary) {
    let new_fields = fields(other_root);
    let Some(new) = dict(other_root, "/AcroForm").filter(|_| !new_fields.is_empty()) else {
        return;
    };
    let form = dict(root, "/AcroForm").unwrap_or_else(|| {
        let form: QPdfDictionary = pdf.new_dictionary().into_indirect().into();
        root.set("/AcroForm", &form);
        form
    });
    // This describes only the fields of the first document.
    form.remove("/XFA");
    let all = array(&form, "/Fields").unwrap_or_else(|| pdf.new_array());
    for field in new_fields {
        all.push(pdf.copy_from_foreign(&field));
    }
    form.set("/Fields", all);
    if boolean(&new, "/NeedAppearances") {
        form.set("/NeedAppearances", pdf.new_bool(true));
    }

    let Some(new_resources) = copy(pdf, new.get("/DR")) else {
        return;
    };
    let resources = dict(&form, "/DR").unwrap_or_else(|| pdf.new_dictionary());
    for kind in new_resources.keys() {
        let Some(new_entries) = dict(&new_resources, &kind) else {
            continue;
        };
        let entries = dict(&resources, &kind).unwrap_or_else(|| pdf.new_dictionary());
        for key in new_entries.keys() {
            if let Some(value) = new_entries.get(&key).filter(|_| !entries.has(&key)) {
                entries.set(&key, value);
            }
        }
        resources.set(&kind, entries);
    }
    form.set("/DR", resources);
}

/// Without this, layers that were hidden would show.
fn append_layers(pdf: &QPdf, root: &QPdfDictionary, other_root: &QPdfDictionary) {
    let Some(new) = copy(pdf, other_root.get("/OCProperties")) else {
        return;
    };
    let Some(layers) = dict(root, "/OCProperties") else {
        root.set("/OCProperties", new);
        return;
    };
    extend(pdf, &layers, &new, "/OCGs");
    let (Some(shown), Some(new_shown)) = (dict(&layers, "/D"), dict(&new, "/D")) else {
        return;
    };
    if is_name(new_shown.get("/BaseState"), "/OFF") {
        let ids = |key| -> HashSet<u32> {
            let list = array(&new_shown, key);
            list.iter()
                .flat_map(|list| list.iter())
                .map(|layer| layer.get_id())
                .collect()
        };
        let on = ids("/ON");
        let hidden = pdf.new_array();
        for layer in array(&new, "/OCGs").iter().flat_map(|list| list.iter()) {
            if !on.contains(&layer.get_id()) {
                hidden.push(layer);
            }
        }
        new_shown.set("/OFF", hidden);
    }
    for key in ["/ON", "/OFF", "/Order", "/RBGroups", "/Locked", "/AS"] {
        extend(pdf, &shown, &new_shown, key);
    }
}

fn append_attachments(pdf: &QPdf, root: &QPdfDictionary, other_root: &QPdfDictionary) {
    let files = |root: &QPdfDictionary| {
        let tree = dict(root, "/Names").and_then(|names| dict(&names, "/EmbeddedFiles"));
        tree.map(tree::names).unwrap_or_default()
    };
    let new = files(other_root);
    if new.is_empty() {
        return;
    }
    let mut all = files(root);
    let mut taken: HashSet<Vec<u8>> = all.iter().map(|(name, _)| name.clone()).collect();
    for (mut name, file) in new {
        while taken.contains(&name) {
            name.push(b'+');
        }
        taken.insert(name.clone());
        if let Some(file) = copy(pdf, Some(file)) {
            all.push((name, file.into()));
        }
    }
    let names = dict(root, "/Names").unwrap_or_else(|| pdf.new_dictionary());
    names.set("/EmbeddedFiles", tree::new_names(pdf, all));
    root.set("/Names", names);
}

/// Copies a dictionary from another document.
fn copy(pdf: &QPdf, object: Option<QPdfObject>) -> Option<QPdfDictionary> {
    let object = object.filter(|object| object.get_type() == Type::Dictionary)?;
    let object = if object.is_indirect() {
        object
    } else {
        object.into_indirect()
    };
    as_dict(pdf.copy_from_foreign(object))
}

fn extend(pdf: &QPdf, target: &QPdfDictionary, source: &QPdfDictionary, key: &str) {
    let Some(new) = array(source, key) else {
        return;
    };
    let all: QPdfArray = array(target, key).unwrap_or_else(|| pdf.new_array());
    for item in new.iter() {
        all.push(item);
    }
    target.set(key, all);
}
