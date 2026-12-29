//! Name trees and number trees: sorted lists that are split over many objects.

use std::collections::HashSet;

use qpdf::{QPdf, QPdfDictionary, QPdfObject, QPdfObjectLike, QPdfObjectType as Type, QPdfScalar};

use super::super::object::{array, as_dict};

pub(super) fn names(root: QPdfDictionary) -> Vec<(Vec<u8>, QPdfObject)> {
    read(root, "/Names", |key| {
        (key.get_type() == Type::String).then(|| key.as_binary_string())
    })
}

pub(super) fn numbers(root: QPdfDictionary) -> Vec<(i64, QPdfObject)> {
    read(root, "/Nums", |key| {
        (key.get_type() == Type::Integer).then(|| QPdfScalar::from(key).as_i64())
    })
}

fn read<K>(
    root: QPdfDictionary,
    leaf: &str,
    read_key: impl Fn(QPdfObject) -> Option<K>,
) -> Vec<(K, QPdfObject)> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut next = vec![root];
    while let Some(node) = next.pop() {
        if node.is_indirect() && !seen.insert(node.get_id()) {
            continue;
        }
        if let Some(list) = array(&node, leaf) {
            let mut items = list.iter();
            while let (Some(key), Some(value)) = (items.next(), items.next()) {
                entries.extend(read_key(key).map(|key| (key, value)));
            }
        }
        if let Some(children) = array(&node, "/Kids") {
            next.extend(children.iter().filter_map(as_dict));
        }
    }
    entries
}

/// Makes a tree with a single node.
pub(super) fn new_names(pdf: &QPdf, mut entries: Vec<(Vec<u8>, QPdfObject)>) -> QPdfObject {
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let list = pdf.new_array();
    for (key, value) in entries {
        list.push(pdf.new_binary_string(key));
        list.push(value);
    }
    pdf.new_dictionary_from([("/Names", list)]).into_indirect()
}

pub(super) fn new_numbers(pdf: &QPdf, mut entries: Vec<(i64, QPdfObject)>) -> QPdfObject {
    entries.sort_by_key(|(key, _)| *key);
    let list = pdf.new_array();
    for (key, value) in entries {
        list.push(pdf.new_integer(key));
        list.push(value);
    }
    pdf.new_dictionary_from([("/Nums", list)]).into_indirect()
}
