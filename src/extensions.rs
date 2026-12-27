// SPDX-License-Identifier: GPL-3.0-only

//! Extensions: folders in `~/.config/rcode/extensions`, each with a file
//! `extension.toml`. They can add
//!
//! - languages: how they look, and how they are built and started,
//! - commands: any program can get the text and change it,
//! - snippets: short words that become a longer text,
//! - colors: `.tmTheme` files next to it,
//! - colorings: `.sublime-syntax` files next to it.
//!
//! An extension has no code that runs inside of rcode, so it can't break or slow
//! down the editor. Its commands are programs that run when they are used.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command as Program, Stdio},
};

use anyhow::{Context, Result, bail};
use rusty_ui::{files, lang::t};
use serde::Deserialize;

use crate::languages::{Language, Languages};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Input {
    /// What is selected, or everything if nothing is.
    #[default]
    Selection,
    File,
    Nothing,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    /// Its output replaces what it got.
    #[default]
    Replace,
    /// It is written at the cursor.
    Insert,
    /// It is shown as a message.
    Message,
    /// It runs in the panel at the bottom.
    Terminal,
    Nothing,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Command {
    pub name: String,
    pub run: String,
    pub keys: String,
    pub input: Input,
    pub output: Output,
    /// Only for these languages. Empty means all.
    pub languages: Vec<String>,
    /// Every time before a file is saved, such as for a formatter.
    pub on_save: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Snippet {
    pub word: String,
    /// `$0` is where the cursor will be.
    pub text: String,
    pub help: String,
    pub languages: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Extension {
    pub name: String,
    pub description: String,
    pub version: String,
    pub author: String,
    pub language: Vec<Language>,
    pub command: Vec<Command>,
    pub snippet: Vec<Snippet>,
    #[serde(skip)]
    pub folder: PathBuf,
    /// Why it can't be used.
    #[serde(skip)]
    pub problem: String,
    #[serde(skip)]
    pub off: bool,
}

pub fn folder() -> PathBuf {
    files::config_home().join("rcode/extensions")
}

/// An empty file with this name in its folder switches an extension off.
const OFF: &str = ".off";

pub fn load() -> Vec<Extension> {
    load_from(&folder())
}

fn load_from(folder: &Path) -> Vec<Extension> {
    let folders = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut all: Vec<Extension> = folders
        .map(|entry| entry.path())
        .filter(|path| path.join("extension.toml").is_file())
        .map(|path| {
            let text = fs::read_to_string(path.join("extension.toml")).unwrap_or_default();
            let mut extension = match toml::from_str::<Extension>(&text) {
                Ok(extension) => extension,
                Err(err) => Extension {
                    problem: err.to_string(),
                    ..Default::default()
                },
            };
            if extension.name.is_empty() {
                let name = path.file_name().unwrap_or_default();
                extension.name = name.to_string_lossy().into();
            }
            extension.off = path.join(OFF).exists();
            extension.folder = path;
            extension
        })
        .collect();
    all.sort_by_key(|extension| extension.name.to_lowercase());
    all
}

impl Extension {
    pub fn is_used(&self) -> bool {
        !self.off && self.problem.is_empty()
    }

    pub fn switch(&mut self, on: bool) -> std::io::Result<()> {
        let file = self.folder.join(OFF);
        match on {
            true => fs::remove_file(file)?,
            false => fs::write(file, "")?,
        }
        self.off = !on;
        Ok(())
    }

    /// The colorings it brings: from files, and made of lists of words.
    pub fn syntaxes(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let files = entries.filter(|entry| {
            let name = entry.file_name();
            name.to_string_lossy().ends_with(".sublime-syntax")
        });
        let texts = files.filter_map(|file| fs::read_to_string(file.path()).ok());
        let simple = self.language.iter().filter_map(Language::simple_syntax);
        texts.chain(simple).collect()
    }

    pub fn summary(&self) -> String {
        let count = |number: usize, one: &'static str, many: &'static str| match number {
            0 => None,
            1 => Some(format!("1 {one}")),
            number => Some(format!("{number} {many}")),
        };
        let parts = [
            count(
                self.language.len(),
                t("language", "jazyk"),
                t("languages", "jazyky"),
            ),
            count(
                self.command.len(),
                t("command", "příkaz"),
                t("commands", "příkazy"),
            ),
            count(
                self.snippet.len(),
                t("snippet", "úryvek"),
                t("snippets", "úryvky"),
            ),
        ];
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        parts.join(", ")
    }
}

impl Command {
    pub fn fits(&self, language: &str) -> bool {
        fits(&self.languages, language)
    }
}

impl Snippet {
    pub fn fits(&self, language: &str) -> bool {
        fits(&self.languages, language)
    }
}

fn fits(languages: &[String], language: &str) -> bool {
    languages.is_empty()
        || languages
            .iter()
            .any(|one| one.eq_ignore_ascii_case(language))
}

/// Everything known, with what the extensions add.
pub fn languages(extensions: &[Extension]) -> Languages {
    let mut languages = Languages::new();
    for extension in extensions.iter().filter(|extension| extension.is_used()) {
        for language in &extension.language {
            languages.add(language.clone());
        }
    }
    languages
}

/// Runs a program with the text as its input, and returns what it says.
pub fn filter(command: &str, input: &str, folder: &Path) -> Result<String> {
    let mut child = Program::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdin = child.stdin.take();
    let input = input.to_string();
    // In a thread, as both sides could wait for each other with a long text.
    let writer = std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            // A program that doesn't read everything is all right.
            let _ = stdin.write_all(input.as_bytes());
        }
    });
    let output = child.wait_with_output()?;
    let _ = writer.join();
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        let text = text.trim();
        let text = match text.is_empty() {
            true => output.status.to_string(),
            false => text.chars().take(600).collect(),
        };
        bail!("{text}");
    }
    String::from_utf8(output.stdout).context("the output is no text")
}

/// Makes a new extension with a language.
pub fn new_language(language: &NewLanguage) -> Result<PathBuf> {
    new_language_in(language, &folder())
}

/// What somebody typed in the form for a new language.
#[derive(Clone, Debug, Default)]
pub struct NewLanguage {
    pub name: String,
    pub files: String,
    pub comment: String,
    pub keywords: String,
    pub run: String,
}

fn new_language_in(new: &NewLanguage, all: &Path) -> Result<PathBuf> {
    let name = new.name.trim();
    if name.is_empty() {
        bail!(t("The language needs a name", "Jazyk potřebuje jméno"));
    }
    let words = |text: &str| -> toml::Value {
        let words = text
            .split([' ', ',', ';', '\n'])
            .map(|word| word.trim_start_matches('.'));
        let words = words.filter(|word| !word.is_empty());
        words
            .map(|word| toml::Value::from(word.to_string()))
            .collect::<Vec<_>>()
            .into()
    };
    let plain: String = name
        .to_lowercase()
        .chars()
        .map(|char| if char.is_alphanumeric() { char } else { '-' })
        .collect();
    let folder = all.join(plain.trim_matches('-'));
    if folder.exists() {
        bail!(
            "{} {}",
            t("This exists already:", "Toto už existuje:"),
            folder.display()
        );
    }
    let text = |text: &str| toml::Value::from(text.trim().to_string());
    let run = new.run.trim();
    let run = match run.is_empty() || run.contains("{file}") {
        true => run.to_string(),
        false => format!("{run} {{file}}"),
    };
    let content = format!(
        "name = {name}\nversion = \"1.0\"\n\n[[language]]\nname = {name}\nfiles = {files}\n\
         comment = {comment}\n# block = [\"/*\", \"*/\"]\nindent = 4\n\
         keywords = {keywords}\ntypes = []\nconstants = []\nstrings = [\"\\\"\", \"'\"]\n\n\
         # For the buttons \"Build\" and \"Run\". {{file}} is the file, {{out}} a place\n\
         # for the finished program.\nbuild = \"\"\nrun = {run}\n",
        name = text(name),
        files = words(&new.files),
        comment = text(&new.comment),
        keywords = words(&new.keywords),
        run = text(&run),
    );
    fs::create_dir_all(&folder)?;
    let file = folder.join("extension.toml");
    fs::write(&file, content)?;
    Ok(file)
}

/// An example that shows everything.
pub fn new_example() -> Result<PathBuf> {
    let folder = folder().join("my-extension");
    let file = folder.join("extension.toml");
    if !file.exists() {
        fs::create_dir_all(&folder)?;
        fs::write(&file, include_str!("example-extension.toml"))?;
    }
    Ok(file)
}

/// Gets an extension from somewhere, such as GitHub. Blocks until it is there.
pub fn install(address: &str) -> Result<PathBuf> {
    let address = address.trim();
    let safe = address.starts_with("https://") || address.starts_with('/');
    if !safe || address.contains(char::is_whitespace) {
        bail!(t(
            "The address should start with https://",
            "Adresa by měla začínat https://",
        ));
    }
    let name = address.trim_end_matches('/').trim_end_matches(".git");
    let name = name.rsplit('/').next().unwrap_or_default();
    if name.is_empty() || name.starts_with(['.', '-']) {
        bail!(t("There is no name in the address", "V adrese není jméno"));
    }
    let target = folder().join(name);
    if target.exists() {
        bail!(t("It is installed already", "Už je nainstalované"));
    }
    fs::create_dir_all(folder())?;
    let output = Program::new("git")
        .args(["clone", "--depth", "1", "--", address])
        .arg(&target)
        // It should fail instead of asking for a password nobody can see.
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .context(t("git is missing", "Chybí git"))?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    if !target.join("extension.toml").is_file() {
        let _ = fs::remove_dir_all(&target);
        bail!(t(
            "This is no extension for rcode: there is no extension.toml",
            "Toto není rozšíření pro rcode: chybí extension.toml",
        ));
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_can_be_read() {
        let example: Extension = toml::from_str(include_str!("example-extension.toml")).unwrap();
        assert!(!example.language.is_empty() && !example.command.is_empty());
        assert!(!example.snippet.is_empty());
    }

    #[test]
    fn makes_a_language() {
        let folder = std::env::temp_dir().join(format!("rcode-test-{}", std::process::id()));
        let new = NewLanguage {
            name: "My \"Lang\"".into(),
            files: ".myl, my".into(),
            comment: "--".into(),
            keywords: "if then else".into(),
            run: "mylang".into(),
        };
        let file = new_language_in(&new, &folder).unwrap();
        assert!(new_language_in(&new, &folder).is_err());
        let all = load_from(&folder);
        assert_eq!(all.len(), 1);
        assert!(all[0].is_used(), "{}", all[0].problem);
        let language = &all[0].language[0];
        assert_eq!(language.name, "My \"Lang\"");
        assert_eq!(language.files, ["myl", "my"]);
        assert_eq!(language.run, "mylang {file}");
        assert_eq!(all[0].syntaxes().len(), 1);
        fs::write(file, "name = 5").unwrap();
        assert!(!load_from(&folder)[0].is_used());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn filters() {
        let here = Path::new("/");
        assert_eq!(filter("tr a-z A-Z", "ahoj", here).unwrap(), "AHOJ");
        assert!(
            filter("echo no >&2; exit 1", "", here)
                .unwrap_err()
                .to_string()
                == "no"
        );
        // More than fits into a pipe, in both directions.
        let long = "x".repeat(1 << 20);
        assert_eq!(filter("cat", &long, here).unwrap().len(), long.len());
    }
}
