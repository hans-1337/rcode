// SPDX-License-Identifier: GPL-3.0-only

//! An open file: its text, its colors, and how it is read and saved.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::SystemTime,
};

use rusty_ui::lang::t;

use crate::{
    buffer::{Buffer, Indent, Selection},
    editor::{Follow, Sight},
    highlight::Highlight,
    languages::Language,
    project::{self, Mark},
};

pub struct Document {
    pub id: usize,
    /// `None` until it is saved the first time.
    pub path: Option<PathBuf>,
    pub buffer: Buffer,
    pub highlight: Highlight,
    pub language: Option<Language>,
    pub sight: Sight,
    /// The lines that git sees as changed.
    pub marks: BTreeMap<usize, Mark>,
    /// Only for looking, and why.
    pub locked: Option<String>,
    /// When the file changed the last time, as far as we know.
    time: Option<SystemTime>,
}

fn changed_at(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|about| about.modified()).ok()
}

impl Document {
    pub fn empty(id: usize, usual: Indent) -> Self {
        Document {
            id,
            path: None,
            buffer: Buffer::new("", usual),
            highlight: Highlight::default(),
            language: None,
            sight: Sight::default(),
            marks: BTreeMap::new(),
            locked: None,
            time: None,
        }
    }

    pub fn read(id: usize, path: &Path, usual: Indent) -> io::Result<Self> {
        let size = fs::metadata(path)?.len();
        if size > 500_000_000 {
            return Err(io::Error::other(t(
                "This file is too large to edit it",
                "Tento soubor je na úpravy příliš velký",
            )));
        }
        let bytes = fs::read(path)?;
        if project::is_binary(&bytes) {
            return Err(io::Error::other(t(
                "This is no text file",
                "Toto není textový soubor",
            )));
        }
        let mut document = Self::empty(id, usual);
        document.time = changed_at(path);
        document.path = Some(path.into());
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(err) => {
                // Saving it would destroy the letters that can't be read.
                document.locked = Some(
                    t(
                        "This text isn't in UTF-8, so it can only be read",
                        "Tento text není v UTF-8, takže ho lze jen číst",
                    )
                    .into(),
                );
                String::from_utf8_lossy(err.as_bytes()).into_owned()
            }
        };
        document.buffer = Buffer::new(&text, usual);
        document.buffer.now_saved();
        Ok(document)
    }

    pub fn name(&self) -> String {
        let name = self.path.as_deref().and_then(Path::file_name);
        name.map_or_else(
            || t("New file", "Nový soubor").into(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    pub fn language_name(&self) -> &str {
        self.language.as_ref().map_or("", |language| &language.name)
    }

    pub fn first_line(&self) -> String {
        self.buffer.line(0).chars().take(200).collect()
    }

    pub fn save(&mut self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Err(ErrorKind::NotFound.into());
        };
        // Into the same file, so that its owner, its rights and links stay.
        fs::write(path, self.buffer.contents())?;
        self.time = changed_at(path);
        self.buffer.now_saved();
        Ok(())
    }

    /// Whether somebody else changed the file.
    pub fn is_old(&self) -> bool {
        let now = self.path.as_deref().and_then(changed_at);
        now.is_some() && now != self.time
    }

    /// Our text counts as the newer one.
    pub fn keep(&mut self) {
        self.time = self.path.as_deref().and_then(changed_at);
    }

    pub fn reload(&mut self) -> io::Result<()> {
        if let Some(path) = &self.path {
            let bytes = fs::read(path)?;
            self.buffer.reload(&String::from_utf8_lossy(&bytes));
            self.keep();
        }
        Ok(())
    }

    pub fn go_to(&mut self, line: usize, column: usize) {
        let place = self.buffer.place(line, column);
        self.select(Selection::at(place));
    }

    pub fn select(&mut self, one: Selection) {
        self.buffer.selections = vec![one];
        self.buffer.end_step();
        self.sight.follow = Follow::Middle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_saves() {
        let usual = Indent {
            tabs: false,
            width: 4,
        };
        let path = std::env::temp_dir().join(format!("rcode-doc-{}", std::process::id()));
        fs::write(&path, "a\r\nb").unwrap();
        let mut document = Document::read(1, &path, usual).unwrap();
        document.buffer.insert("x");
        document.save().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"xa\r\nb");
        assert!(!document.is_old() && document.locked.is_none());
        fs::write(&path, b"\xe8au").unwrap();
        assert!(Document::read(1, &path, usual).unwrap().locked.is_some());
        fs::write(&path, b"a\0").unwrap();
        assert!(Document::read(1, &path, usual).is_err());
        fs::remove_file(path).unwrap();
    }
}
