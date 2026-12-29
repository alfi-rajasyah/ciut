//! Removes pages together with everything that leads to them or only serves them.

use std::collections::HashSet;

use qpdf::{QPdf, QPdfArray, QPdfDictionary, QPdfObject, QPdfObjectLike};

use super::{
    links::{
        Bookmark, Destinations, annotations, is_name, page_of, read_bookmarks, write_bookmarks,
    },
    tree,
};
use crate::{
    Result,
    pdf::{
        content,
        document::error,
        object::{array, as_array, as_dict, as_stream, dict, integer, name},
    },
};

/// Limits the recursion in a damaged or malicious file. Deeper objects stay as they are.
const MAX_DEPTH: usize = 200;

pub(super) fn remove(
    pdf: &QPdf,
    root: &QPdfDictionary,
    kept: &[&QPdfDictionary],
    removed: &[&QPdfDictionary],
) -> Result<()> {
    let dead: HashSet<u32> = removed.iter().map(|page| page.get_id()).collect();
    let destinations = Destinations::read(root);
    let is_dead = |source: &QPdfDictionary| {
        destinations
            .page(source)
            .is_some_and(|page| dead.contains(&page))
    };

    let mut alive_annotations = HashSet::new();
    for page in kept {
        keep_used_resources(pdf, page);
        page.remove("/B");
        let old = annotations(page);
        let new: Vec<_> = old
            .iter()
            .filter(|annotation| !is_dead(annotation))
            .collect();
        alive_annotations.extend(new.iter().map(|annotation| annotation.get_id()));
        if new.len() < old.len() {
            page.set(
                "/Annots",
                pdf.new_array_from(new.iter().map(|annotation| annotation.as_object().clone())),
            );
        }
    }
    root.remove("/Threads");

    let mut bookmarks = read_bookmarks(pdf, root);
    if !bookmarks.is_empty() {
        Bookmark::prune(&mut bookmarks, &is_dead);
        write_bookmarks(pdf, root, &bookmarks);
    }

    let leads_to_dead = |destination: QPdfObject| {
        let page = destinations.resolve(destination).as_ref().and_then(page_of);
        page.is_some_and(|page| dead.contains(&page))
    };
    if let Some(action) = root.get("/OpenAction") {
        let destination = match as_dict(action.clone()) {
            Some(action) => action.get("/D"),
            None => Some(action),
        };
        if destination.is_some_and(leads_to_dead) {
            root.remove("/OpenAction");
        }
    }
    if let Some(names) = dict(root, "/Names")
        && let Some(old) = dict(&names, "/Dests")
    {
        let mut entries = tree::names(old);
        entries.retain(|(_, destination)| !leads_to_dead(destination.clone()));
        names.set("/Dests", tree::new_names(pdf, entries));
    }
    if let Some(old) = dict(root, "/Dests") {
        for key in old.keys() {
            if old.get(&key).is_some_and(leads_to_dead) {
                old.remove(&key);
            }
        }
    }

    if let Some(form) = dict(root, "/AcroForm") {
        // This describes the form with all its pages.
        form.remove("/XFA");
        if let Some(fields) = array(&form, "/Fields") {
            let fields = alive_fields(pdf, &fields, &alive_annotations, 0);
            if fields.is_empty() {
                root.remove("/AcroForm");
            } else {
                form.set("/Fields", fields);
            }
        }
    }
    if let Some(tags) = dict(root, "/StructTreeRoot") {
        remove_tags(pdf, root, &tags, removed, &dead);
    }

    // Any reference that is left now leads to nothing, so the content of the page goes away.
    for id in dead {
        pdf.replace_object(id, 0, pdf.new_null()).map_err(error)?;
    }
    Ok(())
}

/// Pages often share one list with the images and fonts of the whole document. This gives the
/// page its own list with only what it uses.
fn keep_used_resources(pdf: &QPdf, page: &QPdfDictionary) {
    let Some(resources) = dict(page, "/Resources") else {
        return;
    };
    let content = match page.get_page_content_data() {
        Ok(content) => content,
        Err(_) => return,
    };
    let Some(used) = content::names(&content) else {
        return;
    };
    let own = pdf.new_dictionary();
    for key in resources.keys() {
        let Some(value) = resources.get(&key) else {
            continue;
        };
        let entries = as_dict(value.clone())
            .filter(|_| matches!(key.as_str(), "/XObject" | "/Font" | "/Pattern" | "/Shading"));
        let Some(entries) = entries else {
            own.set(&key, value);
            continue;
        };
        let own_entries = pdf.new_dictionary();
        for name in entries
            .keys()
            .into_iter()
            .filter(|name| used.contains(name))
        {
            let Some(entry) = entries.get(&name) else {
                continue;
            };
            if borrows_resources(&entry) {
                return;
            }
            own_entries.set(&name, entry);
        }
        own.set(&key, own_entries);
    }
    page.set("/Resources", own);
}

/// Whether a form or a font without its own resources uses those of the page.
fn borrows_resources(entry: &QPdfObject) -> bool {
    let (dictionary, kind) = match as_stream(entry.clone()) {
        Some(stream) => (stream.get_dictionary(), "/Form"),
        None => match as_dict(entry.clone()) {
            Some(dictionary) => (dictionary, "/Type3"),
            None => return false,
        },
    };
    name(&dictionary, "/Subtype").as_deref() == Some(kind) && !dictionary.has("/Resources")
}

/// The form fields that still show on a page, or never did.
fn alive_fields(pdf: &QPdf, fields: &QPdfArray, alive: &HashSet<u32>, depth: usize) -> QPdfArray {
    let result = pdf.new_array();
    for field in fields.iter() {
        let Some(dictionary) = as_dict(field.clone()) else {
            continue;
        };
        let keep = if let Some(children) = array(&dictionary, "/Kids") {
            if depth < MAX_DEPTH {
                let children = alive_fields(pdf, &children, alive, depth + 1);
                let any = !children.is_empty();
                dictionary.set("/Kids", children);
                any
            } else {
                true
            }
        } else {
            !is_name(dictionary.get("/Subtype"), "/Widget") || alive.contains(&field.get_id())
        };
        if keep {
            result.push(field);
        }
    }
    result
}

/// Removes the accessibility tags of removed pages.
fn remove_tags(
    pdf: &QPdf,
    root: &QPdfDictionary,
    tags: &QPdfDictionary,
    removed: &[&QPdfDictionary],
    dead: &HashSet<u32>,
) {
    let mut seen = HashSet::new();
    let mut alive = HashSet::new();
    if prune_tag(pdf, tags, dead, &mut seen, &mut alive, 0) != Content::Alive {
        root.remove("/StructTreeRoot");
        root.remove("/MarkInfo");
        return;
    }
    tags.remove("/IDTree");
    if let Some(parents) = dict(tags, "/ParentTree") {
        let mut keys = HashSet::new();
        for page in removed {
            keys.extend(integer(page, "/StructParents"));
        }
        let is_alive = |tag: &QPdfObject| alive.contains(&tag.get_id());
        let mut entries = tree::numbers(parents);
        entries.retain_mut(|(key, value)| {
            if keys.contains(key) {
                return false;
            }
            let Some(list) = as_array(value.clone()) else {
                return is_alive(value);
            };
            // The position in the list matters, so removed tags leave a gap.
            let list = list
                .iter()
                .map(|tag| if is_alive(&tag) { tag } else { pdf.new_null() });
            *value = pdf.new_array_from(list).into();
            true
        });
        tags.set("/ParentTree", tree::new_numbers(pdf, entries));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Content {
    Alive,
    /// Never had any, such as an empty table cell.
    Empty,
    Dead,
}

/// Removes content on dead pages from a tag, and tells what is left.
fn prune_tag(
    pdf: &QPdf,
    tag: &QPdfDictionary,
    dead: &HashSet<u32>,
    seen: &mut HashSet<u32>,
    alive: &mut HashSet<u32>,
    depth: usize,
) -> Content {
    if depth > MAX_DEPTH || (tag.is_indirect() && !seen.insert(tag.get_id())) {
        alive.insert(tag.get_id());
        return Content::Alive;
    }
    let on_dead_page = |tag: &QPdfDictionary| {
        let page = tag.get("/Pg").filter(|page| page.is_indirect());
        page.map(|page| dead.contains(&page.get_id()))
    };
    let own_page_is_dead = on_dead_page(tag).unwrap_or(false);
    let known = |is_dead| match is_dead {
        true => Content::Dead,
        false => Content::Alive,
    };
    let Some(content) = tag.get("/K") else {
        return if own_page_is_dead {
            Content::Dead
        } else {
            Content::Empty
        };
    };
    let items: Vec<QPdfObject> = match as_array(content.clone()) {
        Some(items) => items.iter().collect(),
        None => vec![content],
    };
    let items: Vec<(QPdfObject, Content)> = items
        .into_iter()
        .map(|item| {
            let content = match as_dict(item.clone()) {
                None => known(own_page_is_dead),
                Some(item) => match name(&item, "/Type").as_deref() {
                    Some("/MCR" | "/OBJR") => {
                        known(on_dead_page(&item).unwrap_or(own_page_is_dead))
                    }
                    _ => prune_tag(pdf, &item, dead, seen, alive, depth + 1),
                },
            };
            (item, content)
        })
        .collect();
    let has = |wanted| items.iter().any(|(_, content)| *content == wanted);
    let (any_alive, any_dead) = (has(Content::Alive), has(Content::Dead));
    if !any_alive {
        return if any_dead {
            Content::Dead
        } else {
            Content::Empty
        };
    }
    if any_dead {
        let left = items
            .into_iter()
            .filter(|(_, content)| *content != Content::Dead)
            .map(|(item, _)| item);
        tag.set("/K", pdf.new_array_from(left));
    }
    if own_page_is_dead {
        tag.remove("/Pg");
    }
    alive.insert(tag.get_id());
    Content::Alive
}
