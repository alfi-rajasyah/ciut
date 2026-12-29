use std::path::{Path, PathBuf};

use ciut_core::{
    Destination, Error, Outcome,
    pdf::{Edit, Merge, Organize, Pages, Password, Split, SplitBy},
};
use qpdf::{QPdf, QPdfArray, QPdfDictionary, QPdfObject, QPdfObjectLike, QPdfObjectType as Type};
use tempfile::TempDir;

use super::{Builder, Finished, contents, open, run_job};

/// Four pages with links, bookmarks, a form field on pages 1 and 3, tags, and one shared list of
/// resources. Page 1 links to page 4 by number and to page 2 by name.
fn document(name: &str) -> Builder {
    let mut builder = Builder::new();
    let images: Vec<String> = (0..4)
        .map(|at| {
            builder.stream(
                "/Type /XObject /Subtype /Image /Width 100 /Height 100 /BitsPerComponent 8 \
                 /ColorSpace /DeviceGray",
                // Noise, so that the image stays large.
                &(0..10_000u32)
                    .map(|n| {
                        let n = (n + 10_000 * at + 1).wrapping_mul(2_654_435_761);
                        ((n ^ n >> 15).wrapping_mul(2_246_822_519) >> 24) as u8
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let resources = builder.object(format!(
        "<< /XObject << /I1 {} /I2 {} /I3 {} /I4 {} >> >>",
        images[0], images[1], images[2], images[3]
    ));
    // Objects are numbered in order: each page needs its content first.
    let base = builder.objects.len();
    let page = |index: usize| format!("{} 0 R", base + 7 + index * 2);
    let link = |to: &str| format!("<< /Type /Annot /Subtype /Link /Rect [0 0 9 9] {to} >>");
    let field = |page: String, title: &str| {
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T ({title}) /V (value) \
             /Rect [0 0 50 9] /P {page} >>"
        )
    };
    let annotations = [
        builder.object(link(&format!("/Dest [{} /Fit]", page(3)))),
        builder.object(link("/A << /S /GoTo /D (second) >>")),
        builder.object(field(page(0), "name")),
        builder.object(field(page(2), "city")),
        builder.object(link(&format!("/Dest [{} /Fit]", page(0)))),
    ];
    let lists = [
        annotations[..3].join(" "),
        String::new(),
        annotations[3].clone(),
        annotations[4].clone(),
    ];
    for (index, list) in lists.iter().enumerate() {
        let number = index + 1;
        let made = builder.page(
            &format!("/I{number} Do ({name}{number}) Tj"),
            &format!("/Annots [{list}] /Resources {resources} /StructParents {index}"),
        );
        assert_eq!(made, page(index));
    }

    let first = builder.objects.len() + 1;
    let item = |at: usize| format!("{} 0 R", first + at);
    builder.object(format!(
        "<< /Type /Outlines /First {} /Last {} /Count 2 >>",
        item(1),
        item(3)
    ));
    builder.object(format!(
        "<< /Title ({name} chapter) /Parent {} /Next {} /First {} /Last {} /Count -1 \
         /Dest [{} /Fit] >>",
        item(0),
        item(3),
        item(2),
        item(2),
        page(0)
    ));
    builder.object(format!(
        "<< /Title ({name} section) /Parent {} /A << /S /GoTo /D (second) >> >>",
        item(1)
    ));
    builder.object(format!(
        "<< /Title ({name} end) /Parent {} /Prev {} /Dest [{} /Fit] >>",
        item(0),
        item(1),
        page(3)
    ));
    let tags = builder.objects.len() + 1;
    let kids: Vec<String> = (0..4).map(|at| format!("{} 0 R", tags + 1 + at)).collect();
    builder.object(format!(
        "<< /Type /StructTreeRoot /K [{}] /ParentTree << /Nums [0 [{}] 1 [{}] 2 [{}] 3 [{}]] >> >>",
        kids.join(" "),
        kids[0],
        kids[1],
        kids[2],
        kids[3]
    ));
    for at in 0..4 {
        builder.object(format!(
            "<< /Type /StructElem /S /P /P {tags} 0 R /Pg {} /K 0 >>",
            page(at)
        ));
    }
    builder.catalog = format!(
        "/Outlines {} /Names << /Dests << /Names [(second) [{} /Fit]] >> >> \
         /AcroForm << /Fields [{} {}] /DA (/F 9 Tf) >> /StructTreeRoot {tags} 0 R \
         /MarkInfo << /Marked true >> /PageLabels << /Nums [0 << /S /r >>] >>",
        item(0),
        page(1),
        annotations[2],
        annotations[3],
    );
    builder
}

fn get(parent: &QPdfDictionary, key: &str) -> QPdfDictionary {
    parent.get(key).unwrap_or_else(|| panic!("no {key}")).into()
}

fn list(parent: &QPdfDictionary, key: &str) -> Vec<QPdfDictionary> {
    let Some(list) = parent.get(key) else {
        return Vec::new();
    };
    QPdfArray::from(list).iter().map(Into::into).collect()
}

/// Index of the page that a link or a bookmark leads to.
fn target(pdf: &QPdf, source: &QPdfDictionary) -> Option<usize> {
    let mut destination = source
        .get("/Dest")
        .or_else(|| get(source, "/A").get("/D"))?;
    if destination.get_type() == Type::String {
        let names = get(&get(&pdf.get_root()?, "/Names"), "/Dests").get("/Names")?;
        let names: Vec<QPdfObject> = QPdfArray::from(names).iter().collect();
        let name = destination.as_string();
        let at = names.chunks(2).find(|pair| pair[0].as_string() == name)?;
        destination = at[1].clone();
    }
    let page = QPdfArray::from(destination).get(0)?.get_id();
    let pages = pdf.get_pages().unwrap();
    pages.iter().position(|other| other.get_id() == page)
}

fn links(pdf: &QPdf, page: usize) -> Vec<Option<usize>> {
    let page = &pdf.get_pages().unwrap()[page];
    list(page, "/Annots")
        .iter()
        .filter(|annotation| annotation.get("/Subtype").unwrap().as_name() == "/Link")
        .map(|link| target(pdf, link))
        .collect()
}

/// Titles and target pages of all bookmarks, with `>` for each level.
fn bookmarks(pdf: &QPdf) -> Vec<(String, Option<usize>)> {
    fn read(
        pdf: &QPdf,
        parent: &QPdfDictionary,
        level: usize,
        all: &mut Vec<(String, Option<usize>)>,
    ) {
        let mut next = parent.get("/First");
        while let Some(item) = next.map(QPdfDictionary::from) {
            assert_eq!(get(&item, "/Parent").get_id(), parent.get_id());
            let title = item.get("/Title").unwrap().as_string();
            let to = (item.has("/Dest") || item.has("/A")).then(|| target(pdf, &item));
            all.push((">".repeat(level) + &title, to.flatten()));
            read(pdf, &item, level + 1, all);
            next = item.get("/Next");
        }
    }
    let mut all = Vec::new();
    if let Some(root) = pdf.get_root().unwrap().get("/Outlines") {
        read(pdf, &root.into(), 0, &mut all);
    }
    all
}

fn fields(pdf: &QPdf) -> Vec<String> {
    let root = pdf.get_root().unwrap();
    if !root.has("/AcroForm") {
        return Vec::new();
    }
    list(&get(&root, "/AcroForm"), "/Fields")
        .iter()
        .map(|field| field.get("/T").unwrap().as_string())
        .collect()
}

fn text(pdf: &QPdf) -> Vec<String> {
    let texts = contents(pdf);
    texts
        .iter()
        .map(|text| text.split(['(', ')']).nth(1).unwrap().to_owned())
        .collect()
}

fn organize(input: &Path, edits: Vec<Edit>) -> Finished {
    let task = Organize {
        edits,
        password: None,
    };
    run_job(task.job(input.to_owned(), Destination::BesideInput))
}

fn split(input: &Path, by: SplitBy) -> Finished {
    let task = Split { by, password: None };
    run_job(task.job(input.to_owned(), Destination::BesideInput))
}

fn pages(text: &str) -> Pages {
    text.parse().unwrap()
}

fn name(path: &Path) -> &str {
    path.file_name().unwrap().to_str().unwrap()
}

fn merge(inputs: &[&(TempDir, PathBuf)], passwords: Vec<Option<Password>>) -> Finished {
    let inputs = inputs.iter().map(|(_, path)| path.clone()).collect();
    run_job(Merge { passwords }.job(inputs, Destination::BesideInput))
}

#[test]
fn a_merged_file_keeps_links_bookmarks_and_fields() {
    let inputs = [
        document("a").save(),
        document("b").save(),
        document("c").save(),
    ];
    let result = merge(&inputs.each_ref(), Vec::new());
    assert!(result.warnings.is_empty());
    assert_eq!(name(&result.output()), "input-merged.pdf");
    let pdf = open(&result.output());

    let expected: Vec<String> = ["a", "b", "c"]
        .iter()
        .flat_map(|name| (1..=4).map(move |page| format!("{name}{page}")))
        .collect();
    assert_eq!(text(&pdf), expected);
    for start in [0, 4, 8] {
        assert_eq!(links(&pdf, start), [Some(start + 3), Some(start + 1)]);
        assert_eq!(links(&pdf, start + 3), [Some(start)]);
    }
    let bookmark = |title: &str, page| (title.to_owned(), Some(page));
    assert_eq!(
        bookmarks(&pdf)[2..6],
        [
            bookmark("a end", 3),
            bookmark("b chapter", 4),
            bookmark(">b section", 5),
            bookmark("b end", 7),
        ]
    );
    assert_eq!(bookmarks(&pdf).len(), 9);
    assert_eq!(
        fields(&pdf),
        ["name", "city", "name-2", "city-2", "name-3", "city-3"]
    );
}

#[test]
fn merges_the_same_file_twice() {
    let input = document("a").save();
    let result = merge(&[&input, &input], Vec::new());
    assert_eq!(text(&open(&result.output())).len(), 8);

    let outcome = merge(&[&input], Vec::new()).outcome;
    assert!(matches!(outcome, Outcome::Failed(Error::InvalidOptions(_))));
}

#[test]
fn merges_files_with_a_password() {
    let open_file = document("a").save();
    let locked = document("b").save_encrypted("secret");
    let secret = || Some(Password::new("secret"));

    let outcome = merge(&[&open_file, &locked], Vec::new()).outcome;
    assert!(matches!(outcome, Outcome::Failed(Error::PasswordRequired)));

    let result = merge(&[&open_file, &locked], vec![None, secret()]);
    assert_eq!(text(&open(&result.output())).len(), 8);
    assert!(result.warnings[0].contains("no password"));

    let result = merge(&[&locked, &open_file], vec![secret()]);
    assert!(result.warnings.is_empty());
    assert!(QPdf::read_encrypted(result.output(), "secret").is_ok());
}

#[test]
fn splits_into_single_pages() {
    let (_folder, input) = document("a").save();
    let result = split(&input, SplitBy::Every(1));
    let outputs = result.outputs();
    let names: Vec<_> = outputs.iter().map(|path| name(path)).collect();
    assert_eq!(names[..2], ["input-page-1.pdf", "input-page-2.pdf"]);
    assert_eq!(names.len(), 4);
    for (index, path) in outputs.iter().enumerate() {
        let pdf = open(path);
        assert_eq!(text(&pdf), [format!("a{}", index + 1)]);
        assert!(links(&pdf, 0).is_empty(), "their targets are gone");
        // One image has 10 KB.
        let bytes = std::fs::metadata(path).unwrap().len();
        assert!((10_000..15_000).contains(&bytes), "{bytes}");
    }
    assert_eq!(fields(&open(&outputs[0])), ["name"]);
    assert!(fields(&open(&outputs[1])).is_empty());
    assert_eq!(
        bookmarks(&open(&outputs[1])),
        [
            ("a chapter".to_owned(), None),
            (">a section".to_owned(), Some(0))
        ]
    );
}

#[test]
fn splits_by_range() {
    let (_folder, input) = document("a").save();
    let result = split(&input, SplitBy::Ranges(pages("1-2,4-")));
    let outputs = result.outputs();
    assert_eq!(name(&outputs[0]), "input-pages-1-2.pdf");
    assert_eq!(name(&outputs[1]), "input-page-4.pdf");
    let pdf = open(&outputs[0]);
    assert_eq!(text(&pdf), ["a1", "a2"]);
    assert_eq!(links(&pdf, 0), [Some(1)]);
    let tags = get(&pdf.get_root().unwrap(), "/StructTreeRoot");
    assert_eq!(list(&tags, "/K").len(), 2);

    for by in [SplitBy::Every(0), SplitBy::Ranges(pages("3-5"))] {
        let outcome = split(&input, by).outcome;
        assert!(matches!(outcome, Outcome::Failed(Error::InvalidOptions(_))));
    }
}

#[test]
fn deletes_reorders_and_rotates() {
    let (_folder, input) = document("a").save();
    let result = organize(
        &input,
        vec![
            Edit::Rotate(pages("4"), 90),
            Edit::Rotate(pages("3-"), -180),
            Edit::Delete(pages("2")),
            Edit::Keep(pages("4,1,3")),
        ],
    );
    assert_eq!(name(&result.output()), "input-edited.pdf");
    let pdf = open(&result.output());
    assert_eq!(text(&pdf), ["a4", "a1", "a3"]);
    let turns: Vec<_> = pdf
        .get_pages()
        .unwrap()
        .iter()
        .map(|page| page.get("/Rotate").map(|turn| turn.to_string()))
        .collect();
    assert_eq!(turns, [Some("270".into()), None, Some("180".into())]);
    assert_eq!(links(&pdf, 0), [Some(1)]);
    assert_eq!(links(&pdf, 1), [Some(0)]);
    assert_eq!(bookmarks(&pdf).len(), 2);
    assert_eq!(fields(&pdf), ["name", "city"]);
    assert!(!pdf.get_root().unwrap().has("/PageLabels"));
}

#[test]
fn rotation_alone_changes_nothing_else() {
    let (_folder, input) = document("a").save();
    let pdf = open(&organize(&input, vec![Edit::Rotate(pages("1-"), 90)]).output());
    assert_eq!(text(&pdf), ["a1", "a2", "a3", "a4"]);
    assert_eq!(links(&pdf, 0), [Some(3), Some(1)]);
    assert!(pdf.get_root().unwrap().has("/PageLabels"));
}

#[test]
fn a_page_can_appear_twice() {
    let (_folder, input) = document("a").save();
    let pdf = open(&organize(&input, vec![Edit::Keep(pages("1,1,4"))]).output());
    assert_eq!(text(&pdf), ["a1", "a1", "a4"]);
    assert_eq!(links(&pdf, 0), [Some(2)]);
    assert_eq!(links(&pdf, 1), [Some(2)]);
    assert_eq!(fields(&pdf), ["name"]);
}

#[test]
fn refuses_impossible_edits() {
    let (_folder, input) = document("a").save();
    for edit in [
        Edit::Delete(pages("1-4")),
        Edit::Keep(pages("5")),
        Edit::Rotate(pages("1"), 45),
    ] {
        let outcome = organize(&input, vec![edit]).outcome;
        assert!(matches!(outcome, Outcome::Failed(Error::InvalidOptions(_))));
    }
}
