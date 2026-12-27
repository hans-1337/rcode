// SPDX-License-Identifier: GPL-3.0-only

//! rcode edits code in all languages. It sends nothing anywhere.
//!
//! - `buffer.rs`: the text, the cursors, and undoing
//! - `document.rs`: an open file
//! - `languages.rs`, `languages.toml`: what is known about languages
//! - `highlight.rs`: colors the text
//! - `editor.rs`: draws the text
//! - `project.rs`: the files of a folder, searching, git
//! - `tasks.rs`: building and running, and what compilers say
//! - `extensions.rs`: what users add
//! - `picker.rs`: the list at the top for files and commands
//! - `app.rs`: what the window does
//! - `view.rs`: draws the window
//! - `share/rusty-desktop/apps/rcode.toml`: all settings and their defaults
//! - the folder `ui`: what all Rusty apps share

mod app;
mod buffer;
mod document;
mod editor;
mod extensions;
mod highlight;
mod languages;
mod picker;
mod project;
mod tasks;
mod view;

use std::path::PathBuf;

use anyhow::Result;
use rusty_ui::{
    app_settings,
    files::unescaped,
    window::{self, Options},
};

const DESCRIPTION: &str = include_str!("../share/rusty-desktop/apps/rcode.toml");

const HELP: &str = "rcode [FILE[:LINE[:COLUMN]] | FOLDER]...

  --new        opens an empty window
  --settings   opens the settings
  --version    shows the version
  --help       shows this";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(err) = start(&args) {
        eprintln!("rcode: {err:#}");
        std::process::exit(1);
    }
}

fn start(args: &[String]) -> Result<()> {
    let mut paths = Vec::new();
    let mut settings = false;
    let mut new = false;
    for arg in args {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--version" | "-V" => {
                println!("rcode {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--settings" => settings = true,
            "--new" | "-n" => new = true,
            arg if arg.starts_with("--") => anyhow::bail!("{arg}?\n{HELP}"),
            arg => paths.push(place(arg)),
        }
    }
    let description = app_settings::read(DESCRIPTION)?;
    let options = Options {
        id: "rcode",
        title: "rcode".into(),
        size: (1180, 760),
        smallest: (480, 320),
    };
    window::run(options, |win| {
        app::Rcode::new(description, paths, settings, new, win)
    })
}

/// "main.rs:12:5" is a line and a column, unless a file is called that.
fn place(text: &str) -> (PathBuf, usize, usize) {
    let path = |text: &str| match text.strip_prefix("file://") {
        Some(path) => unescaped(path),
        None => std::path::absolute(text).unwrap_or_else(|_| text.into()),
    };
    if path(text).exists() {
        return (path(text), 0, 0);
    }
    let mut numbers = Vec::new();
    let mut rest = text;
    while numbers.len() < 2
        && let Some((before, number)) = rest.rsplit_once(':')
        && let Ok(number) = number.parse()
    {
        numbers.push(number);
        rest = before;
    }
    match numbers[..] {
        [line] => (path(rest), line, 1),
        [column, line] => (path(rest), line, column),
        _ => (path(text), 0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_can_be_read() {
        assert_eq!(app_settings::read(DESCRIPTION).unwrap().pages.len(), 5);
    }

    #[test]
    fn places() {
        assert_eq!(place("/x/a.rs:12:5"), ("/x/a.rs".into(), 12, 5));
        assert_eq!(place("/x/a.rs:12"), ("/x/a.rs".into(), 12, 1));
        assert_eq!(place("/x/a:b"), ("/x/a:b".into(), 0, 0));
        assert_eq!(place("file:///a%20b"), ("/a b".into(), 0, 0));
    }
}
