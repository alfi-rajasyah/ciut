//! Shows a Markdown file on a page of its own.

use std::{
    borrow::Cow,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use opentui::{prelude::*, syntax::SyntaxTheme, widget::MarkdownColors};

use crate::{
    browser,
    model::Notice,
    text::{Key, Text as Texts},
    view::{Styles, app_theme, clean},
};

/// Much longer than most documents. With more, the page takes seconds to open.
const MAX_BYTES: u64 = 300_000;
/// Longer lines are hard to read.
const MAX_WIDTH: u32 = 100;

pub struct Document {
    pub path: PathBuf,
    text: String,
}

pub enum Problem {
    TooLarge,
    System(io::Error),
}

impl Document {
    pub fn read(path: &Path) -> Result<Self, Problem> {
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
            .map_err(Problem::System)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Problem::TooLarge);
        }
        Ok(Self {
            path: path.to_owned(),
            text: String::from_utf8_lossy(&bytes).into_owned(),
        })
    }
}

/// The page with a document. It covers the whole screen.
#[derive(Clone)]
pub struct Page {
    pub path: PathBuf,
    view: View,
    pub scroll: ScrollBox,
    hints: Text,
    styles: Styles,
    keys: &'static [Key],
}

impl Page {
    pub fn new(app: &App, document: &Document, texts: &Texts, theme: ciut_core::Theme) -> Self {
        let (styles, colors) = (Styles::new(theme), app_theme(theme));
        let (syntax, parts) = if theme == ciut_core::Theme::NoColor {
            let (text, code_bg) = (colors.foreground, colors.background);
            let parts = MarkdownColors {
                text,
                heading: text,
                emphasis: text,
                code: text,
                code_bg,
                link: text,
                quote: text,
                marker: text,
                rule: text,
            };
            (SyntaxTheme::new(), parts)
        } else {
            let parts = MarkdownColors {
                // The default is for a dark background only.
                code: colors.accent,
                ..MarkdownColors::from_theme(&colors)
            };
            (SyntaxTheme::from_theme(&colors), parts)
        };
        let markdown = Markdown::new(app)
            .colors(parts)
            .syntax_theme(Arc::new(syntax))
            .max_width(MAX_WIDTH)
            .set_markdown(prepare(&document.text));
        let scroll = ScrollBox::new(app).content_padding(1).grow(1.0);
        scroll.add(&markdown);
        let frame = View::new(app)
            .border(BorderStyle::Single)
            .border_color(colors.border)
            .title(format!(" {} ", clean(&browser::name(&document.path))))
            .title_color(colors.foreground)
            .min_height(0)
            .grow(1.0)
            .child(&scroll);
        let hints = Text::new(app, "")
            .wrap(WrapMode::None)
            .height(1)
            .shrink(0.0)
            .selectable(false);
        let page = Self {
            path: document.path.clone(),
            view: View::new(app)
                .column()
                .grow(1.0)
                .child(&frame)
                .child(&hints),
            scroll,
            hints,
            styles,
            keys: texts.keys_reading,
        };
        page.show_notice(None);
        page
    }

    /// Covers the screen and takes the keyboard.
    pub fn open(&self, app: &App) {
        app.root().add(&self.view);
        self.scroll.focus();
    }

    pub fn close(&self) {
        self.view.detach();
    }

    /// Shows the notice, or else the keys.
    pub fn show_notice(&self, notice: Option<&Notice>) {
        let mut spans = vec![Span::raw(" ")];
        match notice {
            Some(notice) => {
                let style = if notice.is_error {
                    self.styles.bad
                } else {
                    self.styles.good
                };
                spans.push(Span::styled(clean(&notice.text), style));
            }
            None => {
                for (key, does) in self.keys {
                    spans.push(Span::styled(*key, self.styles.strong));
                    spans.push(Span::styled(format!(" {does}   "), self.styles.muted));
                }
            }
        }
        self.hints.set_text(spans);
    }
}

/// The text without characters that could change the terminal, and with its metadata as code.
fn prepare(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let text = text.replace("\r\n", "\n");
    let lines: Vec<Cow<'_, str>> = text
        .split('\n')
        .map(|line| {
            let parts: Vec<_> = line.split('\t').map(clean).collect();
            parts.join("\t").into()
        })
        .collect();
    let end = lines.iter().skip(1).position(|line| line == "---");
    match end {
        // Without the fence, Markdown shows it as one large heading.
        Some(end) if lines[0] == "---" => {
            let (metadata, rest) = (&lines[1..=end], &lines[end + 2..]);
            format!("```yaml\n{}\n```\n{}", metadata.join("\n"), rest.join("\n"))
        }
        _ => lines.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_the_text() {
        assert_eq!(prepare("\u{feff}# A\r\n\tb\x1b[2J"), "# A\n\tb?[2J");
        assert_eq!(
            prepare("---\ntitle: A\n---\n# A\n---\n"),
            "```yaml\ntitle: A\n```\n# A\n---\n"
        );
        for text in ["", "---", "---\nno end", "a\n---\nb\n---"] {
            assert_eq!(prepare(text), text);
        }
    }

    #[test]
    fn reads_only_documents_of_a_normal_size() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        std::fs::write(&path, b"caf\xe9").unwrap();
        assert_eq!(Document::read(&path).ok().unwrap().text, "caf\u{fffd}");
        std::fs::write(&path, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        assert!(matches!(Document::read(&path), Err(Problem::TooLarge)));
        assert!(matches!(
            Document::read(folder.path()),
            Err(Problem::System(_))
        ));
    }
}
