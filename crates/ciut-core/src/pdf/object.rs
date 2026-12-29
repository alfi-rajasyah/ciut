//! Typed access to PDF objects. A value of an unexpected type counts as missing.

use qpdf::{
    QPdfArray, QPdfDictionary, QPdfObject, QPdfObjectLike, QPdfObjectType as Type, QPdfScalar,
    QPdfStream,
};

pub(super) fn as_dict(object: QPdfObject) -> Option<QPdfDictionary> {
    (object.get_type() == Type::Dictionary).then(|| object.into())
}

pub(super) fn as_array(object: QPdfObject) -> Option<QPdfArray> {
    (object.get_type() == Type::Array).then(|| object.into())
}

pub(super) fn as_stream(object: QPdfObject) -> Option<QPdfStream> {
    (object.get_type() == Type::Stream).then(|| object.into())
}

pub(super) fn as_name(object: &QPdfObject) -> Option<String> {
    (object.get_type() == Type::Name).then(|| object.as_name())
}

pub(super) fn as_number(object: QPdfObject) -> Option<f64> {
    matches!(object.get_type(), Type::Integer | Type::Real)
        .then(|| QPdfScalar::from(object).as_f64())
}

pub(super) fn dict(parent: &QPdfDictionary, key: &str) -> Option<QPdfDictionary> {
    as_dict(parent.get(key)?)
}

pub(super) fn array(parent: &QPdfDictionary, key: &str) -> Option<QPdfArray> {
    as_array(parent.get(key)?)
}

pub(super) fn stream(parent: &QPdfDictionary, key: &str) -> Option<QPdfStream> {
    as_stream(parent.get(key)?)
}

pub(super) fn name(parent: &QPdfDictionary, key: &str) -> Option<String> {
    as_name(&parent.get(key)?)
}

pub(super) fn boolean(parent: &QPdfDictionary, key: &str) -> bool {
    parent
        .get(key)
        .is_some_and(|value| value.get_type() == Type::Boolean && value.as_bool())
}

pub(super) fn integer(parent: &QPdfDictionary, key: &str) -> Option<i64> {
    let value = parent.get(key)?;
    (value.get_type() == Type::Integer).then(|| QPdfScalar::from(value).as_i64())
}

pub(super) fn size(parent: &QPdfDictionary, key: &str) -> Option<usize> {
    integer(parent, key)?.try_into().ok()
}

pub(super) fn numbers<const N: usize>(parent: &QPdfDictionary, key: &str) -> Option<[f64; N]> {
    let values: Option<Vec<f64>> = array(parent, key)?.iter().map(as_number).collect();
    values?.try_into().ok()
}

/// A page attribute that may come from a parent node.
pub(super) fn inherited(page: &QPdfDictionary, key: &str) -> Option<QPdfObject> {
    let mut node: QPdfDictionary = page.as_object().clone().into();
    // A limit, because a damaged file may contain a loop.
    for _ in 0..64 {
        if let Some(found) = node.get(key) {
            return Some(found);
        }
        node = dict(&node, "/Parent")?;
    }
    None
}

/// The stream filters in the order in which a reader applies them.
pub(super) fn filters(stream: &QPdfDictionary) -> Vec<String> {
    let Some(filter) = stream.get("/Filter") else {
        return Vec::new();
    };
    match filter.get_type() {
        Type::Name => vec![filter.as_name()],
        Type::Array => QPdfArray::from(filter)
            .iter()
            .map(|item| as_name(&item).unwrap_or_default())
            .collect(),
        _ => Vec::new(),
    }
}

/// The parameters of the last filter.
pub(super) fn last_filter_params(stream: &QPdfDictionary) -> Option<QPdfDictionary> {
    let params = stream.get("/DecodeParms")?;
    match params.get_type() {
        Type::Array => as_dict(QPdfArray::from(params).iter().last()?),
        _ => as_dict(params),
    }
}
