// SPDX-License-Identifier: GPL-3.0-only

//! Colors the text.
//!
//! The colors of a line depend on all lines before it: they could be in a long
//! comment. So the state is remembered every few lines, and after a change, only
//! what follows is looked at again, and only as far as it can be seen.

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use rusty_ui::theme::Color;
use syntect::{
    highlighting::{FontStyle, HighlightState, Highlighter, RangedHighlightIterator, Theme},
    parsing::{
        ParseState, ScopeStack, SyntaxDefinition, SyntaxReference, SyntaxSet, SyntaxSetBuilder,
    },
};

use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

use crate::{buffer::Buffer, languages::Language};

/// Every so many lines, the state is remembered.
const STEP: usize = 32;
/// So many lines are looked at only to know how the first visible one starts.
const FAR: usize = 600;
/// Nobody reads longer lines, and they would take long.
const LONGEST: usize = 4000;

/// A part of a line with the same color, counted in characters.
#[derive(Clone, Copy, Debug, PartialEq, Hash)]
pub struct Span {
    pub length: usize,
    pub color: Color,
    pub bold: bool,
    pub italic: bool,
}

/// All colorings. Reading them takes a moment, so a thread does that.
pub struct Syntaxes {
    known: SyntaxSet,
    /// From extensions. A set of its own, as joining them would take long.
    own: SyntaxSet,
}

impl Syntaxes {
    /// `own` are the texts of ".sublime-syntax" files.
    pub fn new(own: Vec<String>) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let mut builder = SyntaxSetBuilder::new();
        builder.add_plain_text_syntax();
        for text in own {
            match SyntaxDefinition::load_from_str(&text, true, None) {
                Ok(syntax) => builder.add(syntax),
                Err(err) => problems.push(err.to_string()),
            }
        }
        let syntaxes = Syntaxes {
            known: two_face::syntax::extra_newlines(),
            own: builder.build(),
        };
        (syntaxes, problems)
    }

    /// A language that is only known by its coloring.
    pub fn of_file(&self, path: &Path, first_line: &str) -> Option<Language> {
        let name = path.file_name()?.to_string_lossy();
        let end = path.extension().map(|end| end.to_string_lossy());
        let by_name = self.known.find_syntax_by_extension(&name);
        let by_end = || self.known.find_syntax_by_extension(end.as_deref()?);
        let by_line = || self.known.find_syntax_by_first_line(first_line);
        let found = by_name.or_else(by_end).or_else(by_line)?;
        Some(Language {
            name: found.name.clone(),
            ..Default::default()
        })
    }

    /// The names of all colorings that can be chosen.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        let shown = self.known.syntaxes().iter().filter(|syntax| !syntax.hidden);
        shown.map(|syntax| syntax.name.as_str())
    }

    fn find(&self, language: &Language) -> Option<(&SyntaxSet, &SyntaxReference)> {
        let name = language.syntax();
        for set in [&self.own, &self.known] {
            if let Some(syntax) = set.find_syntax_by_name(name) {
                return Some((set, syntax));
            }
        }
        let mut ends = language.files.iter();
        let own = |end: &String| self.own.find_syntax_by_extension(end);
        ends.find_map(own).map(|syntax| (&self.own, syntax))
    }
}

/// The names of the colors that can be chosen, and which ones are for a dark
/// window.
pub const THEMES: [(&str, bool); 13] = [
    ("OneHalfDark", true),
    ("Monokai Extended", true),
    ("Dracula", true),
    ("Nord", true),
    ("gruvbox-dark", true),
    ("Catppuccin Mocha", true),
    ("Solarized (dark)", true),
    ("TwoDark", true),
    ("GitHub", false),
    ("OneHalfLight", false),
    ("gruvbox-light", false),
    ("Catppuccin Latte", false),
    ("Solarized (light)", false),
];

/// A theme by its name, or a ".tmTheme" file of an extension.
pub fn theme(name: &str, dark: bool, folders: &[std::path::PathBuf]) -> Theme {
    for folder in folders {
        let file = folder.join(format!("{name}.tmTheme"));
        if file.is_file() {
            match syntect::highlighting::ThemeSet::get_theme(&file) {
                Ok(theme) => return theme,
                Err(err) => eprintln!("{}: {err}", file.display()),
            }
        }
    }
    let known = EmbeddedLazyThemeSet::theme_names().iter();
    let found = known.copied().find(|known| known.as_name() == name);
    let usual = match dark {
        true => EmbeddedThemeName::OneHalfDark,
        false => EmbeddedThemeName::OneHalfLight,
    };
    two_face::theme::extra().get(found.unwrap_or(usual)).clone()
}

/// The names of the themes in the folder of an extension.
pub fn own_themes(folder: &Path) -> Vec<String> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let names = files.filter_map(|file| {
        let name = file.file_name().to_string_lossy().into_owned();
        Some(name.strip_suffix(".tmTheme")?.to_string())
    });
    names.collect()
}

#[derive(Clone)]
struct State {
    parse: ParseState,
    colors: HighlightState,
}

/// The colors of one file.
#[derive(Default)]
pub struct Highlight {
    /// The state before some lines: every 32nd one, and where it stopped.
    states: BTreeMap<usize, State>,
    lines: HashMap<usize, Vec<Span>>,
}

impl Highlight {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Everything from this line on may look different now.
    pub fn changed(&mut self, line: usize) {
        self.states.split_off(&(line + 1));
        self.lines.retain(|other, _| *other < line);
    }

    pub fn line(&self, line: usize) -> Option<&[Span]> {
        self.lines.get(&line).map(Vec::as_slice)
    }

    /// Looks at everything up to the line `last`, but not for longer than a
    /// moment. Tells whether it is done.
    pub fn update(
        &mut self,
        buffer: &Buffer,
        syntaxes: &Arc<Syntaxes>,
        language: &Language,
        theme: &Theme,
        (first, last): (usize, usize),
    ) -> bool {
        let last = last.min(buffer.lines().saturating_sub(1));
        if (first..=last).all(|line| self.lines.contains_key(&line)) {
            return true;
        }
        let Some((set, syntax)) = syntaxes.find(language) else {
            return true;
        };
        let highlighter = Highlighter::new(theme);
        // Goes on from the closest place above. If all are far away, it starts
        // where a new part of the file seems to begin, which is nearly always
        // right, and far faster than looking at everything before it.
        let near = self.states.range(..=first).next_back();
        let near = near.filter(|(line, _)| first - *line <= FAR);
        let (mut line, mut state) = match near {
            Some((line, state)) => (*line, state.clone()),
            None => {
                let fresh = State {
                    parse: ParseState::new(syntax),
                    colors: HighlightState::new(&highlighter, ScopeStack::new()),
                };
                (
                    if first <= FAR {
                        0
                    } else {
                        beginning(buffer, first)
                    },
                    fresh,
                )
            }
        };
        // Lines far away aren't needed soon.
        if self.lines.len() > 6000 {
            self.lines.clear();
        }
        let started = Instant::now();
        while line <= last {
            if line % STEP == 0 && !self.states.contains_key(&line) {
                self.states.insert(line, state.clone());
            }
            let slice = buffer.line(line);
            let mut text: String = slice.chars().take(LONGEST).collect();
            text.push('\n');
            if let Ok(changes) = state.parse.parse_line(&text, set) {
                let parts =
                    RangedHighlightIterator::new(&mut state.colors, &changes, &text, &highlighter);
                let spans = parts.map(|(style, part, _)| {
                    let color = style.foreground;
                    Span {
                        length: part.trim_end_matches('\n').chars().count(),
                        color: [color.r, color.g, color.b, color.a],
                        bold: style.font_style.contains(FontStyle::BOLD),
                        italic: style.font_style.contains(FontStyle::ITALIC),
                    }
                });
                // It has to go through all of them, also for lines above.
                let spans: Vec<Span> = spans.filter(|span| span.length > 0).collect();
                if line >= first {
                    self.lines.insert(line, spans);
                }
            }
            line += 1;
            if started.elapsed() > Duration::from_millis(12) && line <= last {
                self.states.insert(line, state);
                return false;
            }
        }
        self.states.insert(line, state);
        true
    }
}

/// A line above this one that isn't indented and has an empty one before it.
fn beginning(buffer: &Buffer, line: usize) -> usize {
    let near = line - 60;
    let starts = |line: &usize| {
        let first = buffer.line(*line).chars().next();
        let before = buffer.line(*line - 1).chars().all(char::is_whitespace);
        before && first.is_some_and(|char| char.is_alphanumeric() || "#@/_".contains(char))
    };
    (near - 300..=near).rev().find(starts).unwrap_or(near)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{buffer::Indent, languages::Languages};

    fn colors(text: &str, language: &Language, own: Vec<String>) -> Vec<Vec<Span>> {
        let (syntaxes, problems) = Syntaxes::new(own);
        assert!(problems.is_empty(), "{problems:?}");
        let syntaxes = Arc::new(syntaxes);
        let usual = Indent {
            tabs: false,
            width: 4,
        };
        let buffer = Buffer::new(text, usual);
        let theme = theme("", true, &[]);
        let mut highlight = Highlight::default();
        let last = buffer.lines() - 1;
        while !highlight.update(&buffer, &syntaxes, language, &theme, (0, last)) {}
        (0..=last)
            .map(|line| highlight.line(line).unwrap().to_vec())
            .collect()
    }

    #[test]
    fn colors_rust() {
        let all = Languages::new();
        let rust = all.by_name("rust").unwrap();
        let lines = colors("/* a\nb */ fn main() {}\n", rust, Vec::new());
        // The comment goes on in the second line.
        assert_eq!(lines[0][0].color, lines[1][0].color);
        assert!(lines[1].len() > 3);
        let count: usize = lines[1].iter().map(|span| span.length).sum();
        assert_eq!(count, "b */ fn main() {}".len());
    }

    #[test]
    fn far_away_is_fast() {
        let part = "/* a\n * b */\nfn main() {\n    let a = \"text\";\n}\n\n";
        let buffer = Buffer::new(
            &part.repeat(5000),
            Indent {
                tabs: false,
                width: 4,
            },
        );
        let languages = Languages::new();
        let (syntaxes, _) = Syntaxes::new(Vec::new());
        let syntaxes = Arc::new(syntaxes);
        let rust = languages.by_name("Rust").unwrap();
        let theme = theme("", true, &[]);
        let mut highlight = Highlight::default();
        let mut count = |from: usize| {
            let mut times = 1;
            while !highlight.update(&buffer, &syntaxes, rust, &theme, (from, from + 30)) {
                times += 1;
            }
            (times, highlight.line(from).map(<[Span]>::to_vec))
        };
        let (_, top) = count(3);
        let (times, far) = count(6 * 4000 + 3);
        assert!(times < 100, "{times}");
        assert_eq!(top.unwrap().len(), far.unwrap().len());
    }

    #[test]
    fn colors_a_simple_language() {
        let language = Language {
            name: "Pišqot".into(),
            comment: "#".into(),
            block: vec!["(*".into(), "*)".into()],
            strings: vec!["'".into(), "\"".into()],
            keywords: vec!["když".into(), "end?".into()],
            types: vec!["číslo".into()],
            ..Default::default()
        };
        let own = vec![language.simple_syntax().unwrap()];
        let lines = colors("když x 'a' 12 # no\n'open\ny\n(* a\n* *) y", &language, own);
        let color = |line: usize, index: usize| lines[line][index].color;
        let normal = color(2, 0);
        assert_ne!(color(0, 0), normal);
        assert!(lines[0].len() >= 7, "{:?}", lines[0]);
        assert_ne!(color(3, 0), normal);
        assert_eq!(lines[4].last().unwrap().color, normal);
    }
}
