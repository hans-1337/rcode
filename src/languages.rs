// SPDX-License-Identifier: GPL-3.0-only

//! Which language a file is written in, how it is colored, built and started.
//!
//! The known ones are in `languages.toml`. Extensions can add more.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::buffer::Indent;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Language {
    pub name: String,
    /// The name of the coloring, if it isn't the same.
    pub syntax: String,
    /// Endings of files.
    pub files: Vec<String>,
    /// Whole names of files.
    pub names: Vec<String>,
    /// Programs that are named in the first line, after "#!".
    pub starts: Vec<String>,
    /// What starts a comment.
    pub comment: String,
    /// What is around a comment.
    pub block: Vec<String>,
    pub indent: usize,
    pub tabs: bool,
    pub build: String,
    pub run: String,
    pub test: String,
    // For a simple coloring, if there is no other one.
    pub keywords: Vec<String>,
    pub types: Vec<String>,
    pub constants: Vec<String>,
    /// The quotes around a text.
    pub strings: Vec<String>,
    /// "IF" is the same as "if".
    pub any_case: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Project {
    pub name: String,
    pub file: String,
    /// Files in other languages don't belong to it.
    pub languages: Vec<String>,
    pub build: String,
    pub run: String,
    pub test: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Known {
    language: Vec<Language>,
    project: Vec<Project>,
}

/// All known languages and projects. Later ones count more.
#[derive(Clone, Debug)]
pub struct Languages {
    pub all: Vec<Language>,
    pub projects: Vec<Project>,
}

impl Languages {
    pub fn new() -> Self {
        let known: Known = toml::from_str(include_str!("languages.toml"))
            .expect("the list of languages is a part of the program and tested");
        Languages {
            all: known.language,
            projects: known.project,
        }
    }

    /// From an extension. It may change only a part of a known language.
    pub fn add(&mut self, new: Language) {
        let old = (self.all.iter()).position(|old| old.name.eq_ignore_ascii_case(&new.name));
        let Some(index) = old else {
            return self.all.push(new);
        };
        let mut old = self.all.remove(index);
        let list = |old: &mut Vec<String>, new: Vec<String>| {
            if !new.is_empty() {
                *old = new;
            }
        };
        let text = |old: &mut String, new: String| {
            if !new.is_empty() {
                *old = new;
            }
        };
        if !new.keywords.is_empty() {
            // It brings its own coloring.
            old.syntax = new.name.clone();
        }
        text(&mut old.syntax, new.syntax);
        text(&mut old.comment, new.comment);
        text(&mut old.build, new.build);
        text(&mut old.run, new.run);
        text(&mut old.test, new.test);
        old.files.extend(new.files);
        old.names.extend(new.names);
        old.starts.extend(new.starts);
        list(&mut old.block, new.block);
        list(&mut old.keywords, new.keywords);
        list(&mut old.types, new.types);
        list(&mut old.constants, new.constants);
        list(&mut old.strings, new.strings);
        if new.indent > 0 {
            old.indent = new.indent;
        }
        old.tabs |= new.tabs;
        old.any_case |= new.any_case;
        self.all.push(old);
    }

    pub fn by_name(&self, name: &str) -> Option<&Language> {
        self.all
            .iter()
            .find(|one| one.name.eq_ignore_ascii_case(name))
    }

    /// By the name of the file, or else by its first line.
    pub fn of_file(&self, path: &Path, first_line: &str) -> Option<&Language> {
        let name = path.file_name()?.to_string_lossy();
        let mut all = self.all.iter().rev();
        if let Some(found) = all
            .clone()
            .find(|one| one.names.iter().any(|other| *other == name))
        {
            return Some(found);
        }
        let end = path
            .extension()
            .map(|end| end.to_string_lossy().to_lowercase());
        if let Some(end) = end
            && let Some(found) = all.clone().find(|one| one.files.contains(&end))
        {
            return Some(found);
        }
        // "#!/usr/bin/env python3"
        let start = first_line.strip_prefix("#!")?;
        let mut words = start.split_whitespace();
        let mut program = words.next()?.rsplit('/').next()?;
        if program == "env" {
            program = words.find(|word| !word.starts_with('-'))?;
        }
        let program = program.trim_end_matches(|char: char| char.is_ascii_digit() || char == '.');
        all.find(|one| one.starts.iter().any(|other| other == program))
    }

    /// The project that a file or folder is in, and its folder.
    pub fn project_of(&self, start: &Path) -> Option<(&Project, PathBuf)> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        for folder in start.ancestors() {
            // A file in the home folder doesn't make everything a project.
            if Some(folder) == home.as_deref() || folder == Path::new("/") {
                return None;
            }
            let here = |project: &&Project| folder.join(&project.file).is_file();
            if let Some(project) = self.projects.iter().rev().find(here) {
                // "Make" and "CMake" can be there next to something better.
                let better = self.projects.iter().find(here).unwrap_or(project);
                return Some((better, folder.into()));
            }
        }
        None
    }
}

impl Language {
    pub fn indent(&self, usual: Indent) -> Indent {
        match (self.tabs, self.indent) {
            (true, _) => Indent {
                tabs: true,
                width: usual.width,
            },
            (_, 0) => usual,
            (_, width) => Indent { tabs: false, width },
        }
    }

    pub fn block(&self) -> Option<(&str, &str)> {
        match self.block.as_slice() {
            [open, close] => Some((open, close)),
            _ => None,
        }
    }

    pub fn syntax(&self) -> &str {
        match self.syntax.is_empty() {
            true => &self.name,
            false => &self.syntax,
        }
    }

    /// A coloring made of the words above, in the format of Sublime Text.
    pub fn simple_syntax(&self) -> Option<String> {
        let words = [&self.keywords, &self.types, &self.constants];
        if words.iter().all(|list| list.is_empty()) {
            return None;
        }
        // In YAML, only ' has to be doubled between '…'.
        let quoted = |text: &str| format!("'{}'", text.replace('\'', "''"));
        let mut text = format!(
            "%YAML 1.2\n---\nname: {}\nscope: source.{}\ncontexts:\n  main:\n",
            quoted(&self.name),
            self.name
                .to_lowercase()
                .replace(|c: char| !c.is_alphanumeric(), "-"),
        );
        let mut rule = |lines: &[(&str, &str)]| {
            for (index, (key, value)) in lines.iter().enumerate() {
                let dash = if index == 0 { "- " } else { "  " };
                text.push_str(&format!("    {dash}{key}: {}\n", quoted(value)));
            }
        };
        let mut inside = Vec::new();
        if !self.comment.is_empty() {
            let mark = format!("{}.*", regex::escape(&self.comment));
            rule(&[("match", &mark), ("scope", "comment.line")]);
        }
        if let Some((open, close)) = self.block() {
            rule(&[
                ("match", &regex::escape(open)),
                ("scope", "comment.block"),
                ("push", "block"),
            ]);
            inside.push(("block".into(), "comment.block", regex::escape(close), false));
        }
        for (index, quote) in self.strings.iter().enumerate() {
            let name = format!("string{index}");
            let mark = regex::escape(quote);
            rule(&[
                ("match", &mark),
                ("scope", "string.quoted"),
                ("push", &name),
            ]);
            inside.push((name, "string.quoted", mark, true));
        }
        let number =
            r"\b(0[xX][0-9a-fA-F_]+|0[bB][01_]+|[0-9][0-9_]*(\.[0-9_]+)?([eE][+-]?[0-9]+)?)\b";
        rule(&[("match", number), ("scope", "constant.numeric")]);
        let case = if self.any_case { "(?i)" } else { "" };
        let scopes = ["keyword.control", "storage.type", "constant.language"];
        for (list, scope) in words.into_iter().zip(scopes) {
            if !list.is_empty() {
                let list: Vec<String> = list.iter().map(|word| regex::escape(word)).collect();
                let words = format!(r"{case}(?<!\w)({})(?!\w)", list.join("|"));
                rule(&[("match", &words), ("scope", scope)]);
            }
        }
        rule(&[
            ("match", r"\b[A-Za-z_]\w*(?=\s*\()"),
            ("scope", "entity.name.function"),
        ]);
        for (name, scope, end, escapes) in inside {
            text.push_str(&format!("  {name}:\n    - meta_scope: {scope}\n"));
            if escapes {
                text.push_str("    - match: '\\\\.'\n      scope: constant.character.escape\n");
                // Without its end, it would color the rest of the file.
                text.push_str("    - match: '$\\n?'\n      pop: true\n");
            }
            text.push_str(&format!("    - match: {}\n      pop: true\n", quoted(&end)));
        }
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_languages() {
        let all = Languages::new();
        let name = |file: &str, line: &str| {
            let found = all.of_file(Path::new(file), line);
            found.map(|language| language.name.as_str())
        };
        assert_eq!(name("/a/main.rs", ""), Some("Rust"));
        assert_eq!(name("/a/CMakeLists.txt", ""), Some("CMake"));
        assert_eq!(name("/a/START.PY", ""), Some("Python"));
        assert_eq!(name("/a/run", "#!/usr/bin/env python3"), Some("Python"));
        assert_eq!(name("/a/run", "#!/bin/bash -e"), Some("Shell"));
        assert_eq!(name("/a/run", "hello"), None);
    }

    #[test]
    fn every_language_is_colored() {
        let set = two_face::syntax::extra_newlines();
        let bare = |language: &Language| {
            let known = set.find_syntax_by_name(language.syntax()).is_some();
            !known && language.simple_syntax().is_none()
        };
        let all = Languages::new().all.into_iter().filter(bare);
        let names: Vec<String> = all.map(|language| language.name).collect();
        assert!(names.is_empty(), "these have no colors: {names:?}");
    }

    #[test]
    fn extensions_change_languages() {
        let mut all = Languages::new();
        let count = all.all.len();
        all.add(Language {
            name: "python".into(),
            run: "pypy {file}".into(),
            files: vec!["pyx".into()],
            ..Default::default()
        });
        assert_eq!(all.all.len(), count);
        let python = all.of_file(Path::new("a.pyx"), "").unwrap();
        assert_eq!(
            (python.run.as_str(), python.comment.as_str()),
            ("pypy {file}", "#")
        );
    }
}
