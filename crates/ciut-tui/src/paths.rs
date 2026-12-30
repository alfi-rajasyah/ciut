//! Reads the paths that a terminal pastes when the user drops files on it.
//!
//! Terminals do not agree on a format: some quote a path, some escape it, some send a `file://`
//! URL, and several files come on one line or on several lines.

use std::path::{Component, Path, PathBuf};

/// Splits pasted text into paths. The paths may not exist.
pub fn parse(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .flat_map(|line| {
            // An unquoted path with spaces is ambiguous, so a file that exists wins.
            if Path::new(line).exists() {
                vec![line.to_owned()]
            } else {
                split(line, cfg!(windows))
            }
        })
        .map(|word| resolve(&word))
        .collect()
}

/// Splits a line as a shell does. On Windows a backslash is part of the path.
fn split(line: &str, windows: bool) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (None, '"') => (quote, started) = (Some(c), true),
            (None, '\'') if !windows => (quote, started) = (Some(c), true),
            (None | Some('"'), '\\') if !windows => {
                word.extend(chars.next());
                started = true;
            }
            (None, _) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            _ => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

fn resolve(word: &str) -> PathBuf {
    if let Some(url) = word.strip_prefix("file://") {
        let path = percent_decode(url.strip_prefix("localhost").unwrap_or(url));
        // file:///C:/folder
        let drive = path.as_bytes().get(2) == Some(&b':');
        return PathBuf::from(if drive { &path[1..] } else { &path });
    }
    if let Some(rest) = word.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with(['/', '\\']))
        && let Some(home) = std::env::home_dir()
    {
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    PathBuf::from(word)
}

/// The absolute path without `..`, so that a file has the same path from everywhere. Symbolic links
/// stay, unless a `..` leaves one, because that goes to the parent of the real folder.
pub fn clean(path: PathBuf) -> PathBuf {
    // Windows removes `..` here.
    let path = std::path::absolute(&path).unwrap_or(path);
    let mut result = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            if result.is_symlink()
                && let Ok(real) = result.canonicalize()
            {
                result = real;
            }
            result.pop();
        } else {
            result.push(component);
        }
    }
    result
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = (bytes[index] == b'%')
            .then(|| text.get(index + 1..index + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        decoded.push(hex.unwrap_or(bytes[index]));
        index += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(decoded).unwrap_or_else(|_| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_quoted_and_escaped_paths() {
        assert_eq!(
            split(r#"/a/b\ c.pdf '/d e.pdf' "/f\"g.pdf""#, false),
            ["/a/b c.pdf", "/d e.pdf", "/f\"g.pdf"]
        );
        assert_eq!(
            split(r#""C:\My Files\a.pdf" C:\it's.pdf"#, true),
            [r"C:\My Files\a.pdf", r"C:\it's.pdf"]
        );
    }

    #[test]
    fn reads_urls_and_lines() {
        assert_eq!(
            parse("file:///tmp/a%20b.pdf\r\nfile:///C:/x.pdf\n\n"),
            [Path::new("/tmp/a b.pdf"), Path::new("C:/x.pdf")]
        );
        assert_eq!(percent_decode("50%é%zz%"), "50%é%zz%");
    }

    #[test]
    fn keeps_an_unquoted_path_with_spaces_if_it_exists() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("my file.pdf");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(parse(file.to_str().unwrap()), [file]);
    }

    #[test]
    fn removes_parent_folders() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().to_owned();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        assert_eq!(clean(root.join("a/b/../../c.jpg")), root.join("c.jpg"));
        assert_eq!(clean("/../..".into()), clean("/".into()));
        #[cfg(unix)]
        {
            // The temporary folder of macOS is behind a symbolic link.
            let root = root.canonicalize().unwrap();
            std::os::unix::fs::symlink(root.join("a/b"), root.join("link")).unwrap();
            assert_eq!(clean(root.join("link/c.jpg")), root.join("link/c.jpg"));
            assert_eq!(clean(root.join("link/../c.jpg")), root.join("a/c.jpg"));
        }
    }
}
