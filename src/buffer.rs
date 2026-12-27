// SPDX-License-Identifier: GPL-3.0-only

//! The text of a file: the cursors in it, changes, and undoing them.
//!
//! Positions count characters from the start of the file. There can be several
//! cursors, and everything happens at all of them.

use std::{
    ops::Range,
    time::{Duration, Instant},
};

use ropey::{Rope, RopeSlice};
use unicode_width::UnicodeWidthChar;

/// A cursor, or everything between `anchor` and `head`, where the cursor is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
    /// The column that up and down try to stay in.
    wanted: Option<usize>,
}

impl Selection {
    pub fn new(anchor: usize, head: usize) -> Self {
        Selection {
            anchor,
            head,
            wanted: None,
        }
    }
    pub fn at(place: usize) -> Self {
        Self::new(place, place)
    }
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// At `from`, one text was replaced by another.
#[derive(Clone, Debug)]
struct Edit {
    from: usize,
    removed: String,
    added: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Typing,
    Deleting,
    Other,
}

/// What one "undo" takes back.
#[derive(Debug)]
struct Step {
    edits: Vec<Edit>,
    before: Vec<Selection>,
    after: Vec<Selection>,
    kind: Kind,
    time: Instant,
    /// Every state of the text has a number, to know whether it is saved.
    number: u64,
    previous: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Indent {
    pub tabs: bool,
    pub width: usize,
}

impl Indent {
    pub fn text(&self) -> String {
        match self.tabs {
            true => "\t".into(),
            false => " ".repeat(self.width),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    /// So many lines, negative is up.
    Lines(isize),
    /// The first letter of the line, and then its very start.
    LineStart,
    LineEnd,
    FileStart,
    FileEnd,
}

pub struct Buffer {
    text: Rope,
    pub selections: Vec<Selection>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    number: u64,
    last_number: u64,
    saved: u64,
    /// The first line that changed since somebody asked.
    changed: Option<usize>,
    pub indent: Indent,
    pub crlf: bool,
}

const PAIRS: [(char, char); 6] = [
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('"', '"'),
    ('\'', '\''),
    ('`', '`'),
];

impl Buffer {
    pub fn new(text: &str, usual: Indent) -> Self {
        let crlf = text.contains("\r\n");
        let text = match crlf {
            true => text.replace("\r\n", "\n"),
            false => text.to_string(),
        };
        Buffer {
            indent: find_indent(&text).unwrap_or(usual),
            text: Rope::from_str(&text),
            selections: vec![Selection::at(0)],
            undo: Vec::new(),
            redo: Vec::new(),
            number: 0,
            last_number: 0,
            saved: 0,
            changed: Some(0),
            crlf,
        }
    }

    pub fn text(&self) -> &Rope {
        &self.text
    }

    /// The text as it is saved.
    pub fn contents(&self) -> String {
        let text = self.text.to_string();
        match self.crlf {
            true => text.replace('\n', "\r\n"),
            false => text,
        }
    }

    pub fn is_changed(&self) -> bool {
        self.number != self.saved
    }

    pub fn now_saved(&mut self) {
        self.saved = self.number;
        self.end_step();
    }

    /// Changes with every edit.
    pub fn version(&self) -> u64 {
        self.number
    }

    pub fn take_changed(&mut self) -> Option<usize> {
        self.changed.take()
    }

    pub fn lines(&self) -> usize {
        self.text.len_lines()
    }

    pub fn len(&self) -> usize {
        self.text.len_chars()
    }

    /// Without the line break.
    pub fn line(&self, line: usize) -> RopeSlice<'_> {
        let start = self.text.line_to_char(line);
        self.text.slice(start..self.line_end(line))
    }

    pub fn line_start(&self, line: usize) -> usize {
        self.text.line_to_char(line.min(self.lines()))
    }

    pub fn line_end(&self, line: usize) -> usize {
        match line + 1 < self.lines() {
            true => self.text.line_to_char(line + 1) - 1,
            false => self.len(),
        }
    }

    pub fn line_of(&self, place: usize) -> usize {
        self.text.char_to_line(place.min(self.len()))
    }

    /// Line and column, both from 0. The column counts characters.
    pub fn position(&self, place: usize) -> (usize, usize) {
        let line = self.line_of(place);
        (line, place.min(self.len()) - self.line_start(line))
    }

    pub fn place(&self, line: usize, column: usize) -> usize {
        let line = line.min(self.lines() - 1);
        (self.line_start(line) + column).min(self.line_end(line))
    }

    pub fn char(&self, place: usize) -> Option<char> {
        self.text.get_char(place)
    }

    pub fn slice(&self, range: Range<usize>) -> String {
        let end = range.end.min(self.len());
        self.text.slice(range.start.min(end)..end).to_string()
    }

    // How it looks: a tab reaches to the next stop, and some letters are wide.

    /// Where a character is on the screen, counted in columns.
    pub fn column_of(&self, place: usize) -> usize {
        let (line, count) = self.position(place);
        let mut column = 0;
        for char in self.line(line).chars().take(count) {
            column += width(char, column, self.indent.width);
        }
        column
    }

    /// The character that is nearest to a column.
    pub fn at_column(&self, line: usize, wanted: usize) -> usize {
        let line = line.min(self.lines() - 1);
        let start = self.line_start(line);
        let mut column = 0;
        for (index, char) in self.line(line).chars().enumerate() {
            let next = column + width(char, column, self.indent.width);
            if wanted < next {
                return start + index + usize::from(wanted - column > next - wanted);
            }
            column = next;
        }
        self.line_end(line)
    }

    // Changing

    pub fn main(&self) -> Selection {
        self.selections.last().copied().unwrap_or(Selection::at(0))
    }

    /// Replaces several parts at once. They must be sorted and not overlap.
    fn apply(&mut self, parts: Vec<(Range<usize>, String)>, kind: Kind, after: Vec<Selection>) {
        let mut edits = Vec::new();
        for (range, added) in parts.into_iter().rev() {
            if range.is_empty() && added.is_empty() {
                continue;
            }
            edits.push(Edit {
                from: range.start,
                removed: self.slice(range),
                added,
            });
        }
        if edits.is_empty() {
            self.selections = after;
            return self.tidy();
        }
        for edit in &edits {
            self.replace(edit.from, edit.removed.chars().count(), &edit.added);
        }
        self.redo.clear();
        self.last_number += 1;
        let before = std::mem::replace(&mut self.selections, after);
        self.tidy();
        let previous = std::mem::replace(&mut self.number, self.last_number);
        // Several letters are undone together, until a pause or a new word.
        let space = edits[0].added.chars().all(char::is_whitespace);
        if let Some(step) = self.undo.last_mut()
            && kind != Kind::Other
            && step.kind == kind
            && step.after == before
            && !(space && kind == Kind::Typing)
            && step.time.elapsed() < Duration::from_millis(1200)
        {
            step.edits.extend(edits);
            step.after = self.selections.clone();
            step.time = Instant::now();
            step.number = self.number;
            return;
        }
        self.undo.push(Step {
            edits,
            before,
            after: self.selections.clone(),
            kind,
            time: Instant::now(),
            number: self.number,
            previous,
        });
    }

    fn replace(&mut self, from: usize, count: usize, with: &str) {
        let line = self.text.char_to_line(from);
        self.changed = Some(self.changed.map_or(line, |old| old.min(line)));
        self.text.remove(from..from + count);
        self.text.insert(from, with);
    }

    /// The next change can't be undone together with the last one.
    pub fn end_step(&mut self) {
        if let Some(step) = self.undo.last_mut() {
            step.kind = Kind::Other;
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(step) = self.undo.pop() else {
            return false;
        };
        for edit in step.edits.iter().rev() {
            self.replace(edit.from, edit.added.chars().count(), &edit.removed);
        }
        self.selections = step.before.clone();
        self.number = step.previous;
        self.redo.push(step);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(mut step) = self.redo.pop() else {
            return false;
        };
        for edit in &step.edits {
            self.replace(edit.from, edit.removed.chars().count(), &edit.added);
        }
        self.selections = step.after.clone();
        self.number = step.number;
        step.kind = Kind::Other;
        self.undo.push(step);
        true
    }

    /// Sorts the cursors and joins those that met.
    fn tidy(&mut self) {
        let len = self.len();
        let main = self.main();
        for one in &mut self.selections {
            one.anchor = one.anchor.min(len);
            one.head = one.head.min(len);
        }
        if self.selections.len() < 2 {
            return;
        }
        self.selections
            .sort_by_key(|one| (one.range().start, one.range().end));
        let mut joined: Vec<Selection> = Vec::with_capacity(self.selections.len());
        for one in self.selections.drain(..) {
            match joined.last_mut() {
                Some(last)
                    if one.range().start < last.range().end
                        || one.range().start == last.range().end
                            && (one.is_empty() || last.is_empty()) =>
                {
                    let range = last.range().start..last.range().end.max(one.range().end);
                    let backwards = one.head < one.anchor || last.head < last.anchor;
                    *last = match backwards {
                        true => Selection::new(range.end, range.start),
                        false => Selection::new(range.start, range.end),
                    };
                }
                _ => joined.push(one),
            }
        }
        // The newest one stays the last, as the window follows it.
        let inside = |one: &Selection| {
            let range = one.range();
            range.start <= main.head && main.head <= range.end
        };
        if let Some(index) = joined.iter().position(inside) {
            let one = joined.remove(index);
            joined.push(one);
        }
        self.selections = joined;
    }

    /// The cursors from top to bottom.
    fn sorted(&self) -> Vec<Selection> {
        let mut all = self.selections.clone();
        all.sort_by_key(|one| one.range().start);
        all
    }

    /// Replaces something at every cursor. For each one, `what` tells the part,
    /// the new text, and where in it the cursor should be.
    fn at_each(
        &mut self,
        kind: Kind,
        mut what: impl FnMut(&Self, Selection) -> (Range<usize>, String, Range<usize>),
    ) {
        let mut parts: Vec<(Range<usize>, String)> = Vec::new();
        let mut after = Vec::new();
        let mut moved = 0isize;
        for one in self.sorted() {
            let (mut range, text, place) = what(self, one);
            // Two cursors could want to delete the same.
            if let Some((last, _)) = parts.last() {
                range.start = range.start.max(last.end);
                range.end = range.end.max(range.start);
            }
            let start = (range.start as isize + moved) as usize;
            after.push(Selection::new(start + place.start, start + place.end));
            moved += text.chars().count() as isize - range.len() as isize;
            parts.push((range, text));
        }
        self.apply(parts, kind, after);
    }

    /// Replaces every selection by the text.
    pub fn insert(&mut self, text: &str) {
        let count = text.chars().count();
        let kind = match count {
            1 if text != "\n" => Kind::Typing,
            _ => Kind::Other,
        };
        self.at_each(kind, |_, one| (one.range(), text.into(), count..count));
    }

    /// Replaces exactly this part, and leaves the cursor behind it.
    pub fn replace_part(&mut self, range: Range<usize>, text: &str) {
        let end = range.start + text.chars().count();
        self.apply(
            vec![(range, text.into())],
            Kind::Other,
            vec![Selection::at(end)],
        );
    }

    /// Replaces many parts at once, sorted from top to bottom.
    pub fn replace_parts(&mut self, parts: Vec<(Range<usize>, String)>) {
        let place = self.main().head;
        self.apply(parts, Kind::Other, vec![Selection::at(place)]);
    }

    /// A new text for everything, such as from a formatter. The cursor stays
    /// about where it is, and only what is different counts as changed.
    pub fn set_text(&mut self, text: &str) {
        let (line, column) = self.position(self.main().head);
        let text = text.replace("\r\n", "\n");
        let same = |(old, new): &(char, char)| old == new;
        let start = self.text.chars().zip(text.chars()).take_while(same).count();
        let count = text.chars().count();
        let most = self.len().min(count) - start;
        let mut back = self.text.chars_at(self.len());
        let back = std::iter::from_fn(|| back.prev());
        let end = back
            .zip(text.chars().rev())
            .take(most)
            .take_while(same)
            .count();
        let middle = text.chars().skip(start).take(count - start - end).collect();
        let range = start..self.len() - end;
        self.apply(vec![(range, middle)], Kind::Other, Vec::new());
        self.selections = vec![Selection::at(self.place(line, column))];
    }

    /// The file changed on the disk.
    pub fn reload(&mut self, text: &str) {
        self.crlf = text.contains("\r\n");
        self.set_text(text);
        self.now_saved();
    }

    /// A typed letter. Brackets and quotes come in pairs if `pairs` is on.
    pub fn type_char(&mut self, char: char, pairs: bool) {
        let mut text = [0; 4];
        let text = char.encode_utf8(&mut text);
        if !pairs {
            return self.insert(text);
        }
        let closing = PAIRS.iter().find(|(open, _)| *open == char);
        let closes = PAIRS.iter().any(|(_, close)| *close == char);
        // Typing over the one that is there already.
        let next = |buffer: &Self, one: &Selection| buffer.char(one.head);
        if closes
            && (self.selections.iter()).all(|one| one.is_empty() && next(self, one) == Some(char))
        {
            for one in &mut self.selections {
                *one = Selection::at(one.head + 1);
            }
            return;
        }
        let Some((open, close)) = closing.copied() else {
            return self.insert(text);
        };
        // Something selected gets put between them.
        if self.selections.iter().all(|one| !one.is_empty()) {
            return self.at_each(Kind::Other, |buffer, one| {
                let inside = buffer.slice(one.range());
                let end = 1 + inside.chars().count();
                (one.range(), format!("{open}{inside}{close}"), 1..end)
            });
        }
        let quote = open == close;
        let fits = self.selections.iter().all(|one| {
            let after = self.char(one.head);
            let before = one.head.checked_sub(1).and_then(|at| self.char(at));
            let word = |char: Option<char>| char.is_some_and(|c| c.is_alphanumeric() || c == '_');
            // Not in front of a word, and not in "don't".
            let free = !word(after) && !matches!(after, Some('"' | '\'' | '`'));
            free && !(quote && (word(before) || before == Some(open)))
        });
        match fits {
            true => self.at_each(Kind::Typing, |_, one| {
                (one.range(), format!("{open}{close}"), 1..1)
            }),
            false => self.insert(text),
        }
    }

    /// A new line that starts where the last one did, or deeper in a block.
    pub fn new_line(&mut self) {
        let unit = self.indent.text();
        self.at_each(Kind::Other, |buffer, one| {
            let range = one.range();
            let (line, column) = buffer.position(range.start);
            let mut space = buffer.space_before(line);
            space.truncate(
                space
                    .char_indices()
                    .nth(column)
                    .map_or(space.len(), |(at, _)| at),
            );
            let before = buffer.slice(buffer.line_start(line)..range.start);
            let before = before.trim_end().chars().last();
            let deeper = matches!(before, Some('{' | '(' | '[' | ':'));
            let mut text = format!("\n{space}");
            if deeper {
                text.push_str(&unit);
            }
            let end = text.chars().count();
            // The closing bracket goes on a line of its own.
            let after = buffer.char(range.end);
            let pair = PAIRS.iter().find(|(open, _)| Some(*open) == before);
            if deeper && pair.is_some_and(|(_, close)| Some(*close) == after) {
                text.push_str(&format!("\n{space}"));
            }
            (range, text, end..end)
        });
    }

    /// An empty line above or below, no matter where in the line the cursor is.
    pub fn open_line(&mut self, above: bool) {
        for one in &mut self.selections {
            let line = self.text.char_to_line(one.head);
            let last = line + 1 >= self.text.len_lines();
            let place = match above {
                true => self.text.line_to_char(line),
                false if last => self.text.len_chars(),
                false => self.text.line_to_char(line + 1) - 1,
            };
            *one = Selection::at(place);
        }
        match above {
            false => self.new_line(),
            true => self.at_each(Kind::Other, |buffer, one| {
                let space = buffer.space_before(buffer.line_of(one.head));
                let end = space.chars().count();
                (one.range(), format!("{space}\n"), end..end)
            }),
        }
    }

    /// The spaces and tabs at the start of a line.
    pub fn space_before(&self, line: usize) -> String {
        let chars = self.line(line).chars();
        chars
            .take_while(|char| matches!(char, ' ' | '\t'))
            .collect()
    }

    pub fn delete(&mut self, way: Move, pairs: bool) {
        let kind = match way {
            Move::Left | Move::Right => Kind::Deleting,
            _ => Kind::Other,
        };
        let tab = self.indent;
        self.at_each(kind, |buffer, one| {
            if !one.is_empty() {
                return (one.range(), String::new(), 0..0);
            }
            let at = one.head;
            let to = buffer.go(one, way).head;
            let mut range = at.min(to)..at.max(to);
            if way == Move::Left {
                let (line, column) = buffer.position(at);
                let before = buffer.slice(buffer.line_start(line)..at);
                let neighbours = (buffer.char(at.wrapping_sub(1)), buffer.char(at));
                let is_pair =
                    |(open, close): &(char, char)| neighbours == (Some(*open), Some(*close));
                if !tab.tabs && column > 0 && before.chars().all(|char| char == ' ') {
                    // A whole step of the indentation.
                    let left = (column - 1) / tab.width * tab.width;
                    range.start = at - (column - left);
                } else if pairs && PAIRS.iter().any(is_pair) {
                    range.end = at + 1;
                }
            }
            (range, String::new(), 0..0)
        });
    }

    // Whole lines

    /// The lines that a cursor touches. A selection up to the start of a line
    /// doesn't mean this line.
    pub fn lines_of(&self, one: Selection) -> Range<usize> {
        let range = one.range();
        let first = self.line_of(range.start);
        let mut last = self.line_of(range.end);
        if last > first && self.line_start(last) == range.end {
            last -= 1;
        }
        first..last + 1
    }

    fn all_lines(&self) -> Vec<usize> {
        let mut lines: Vec<usize> = (self.selections.iter())
            .flat_map(|one| self.lines_of(*one))
            .collect();
        lines.sort();
        lines.dedup();
        lines
    }

    /// Changes the start of every selected line: how much of it goes away, and
    /// what comes instead.
    fn change_starts(&mut self, what: impl Fn(&Self, usize) -> (Range<usize>, String)) {
        let mut parts = Vec::new();
        for line in self.all_lines() {
            let start = self.line_start(line);
            let (range, text) = what(self, line);
            parts.push((start + range.start..start + range.end, text));
        }
        let shift = |place: usize| {
            let mut moved = place as isize;
            for (range, text) in &parts {
                if range.start > place {
                    break;
                }
                if range.start == place && range.is_empty() && !text.is_empty() {
                    // At the very start of a line, a cursor moves on.
                    moved += text.chars().count() as isize;
                    continue;
                }
                let gone = range.end.min(place) - range.start;
                moved += text.chars().count() as isize - gone as isize;
            }
            moved.max(0) as usize
        };
        let after = self
            .selections
            .iter()
            .map(|one| Selection::new(shift(one.anchor), shift(one.head)));
        let after = after.collect();
        self.apply(parts, Kind::Other, after);
    }

    pub fn indent_lines(&mut self) {
        let text = self.indent.text();
        self.change_starts(|buffer, line| match buffer.line(line).len_chars() {
            0 => (0..0, String::new()),
            _ => (0..0, text.clone()),
        });
    }

    pub fn outdent_lines(&mut self) {
        let width = self.indent.width;
        self.change_starts(|buffer, line| {
            let space = buffer.space_before(line);
            let count = match space.starts_with('\t') {
                true => 1,
                false => space.chars().take(width).take_while(|c| *c == ' ').count(),
            };
            (0..count, String::new())
        });
    }

    /// The Tab key: indents selected lines, or goes to the next stop.
    pub fn tab(&mut self) {
        let several = |one: &Selection| self.lines_of(*one).len() > 1;
        if self.selections.iter().any(several) {
            return self.indent_lines();
        }
        let indent = self.indent;
        self.at_each(Kind::Typing, |buffer, one| {
            let text = match indent.tabs {
                true => "\t".into(),
                false => {
                    let column = buffer.column_of(one.range().start);
                    " ".repeat(indent.width - column % indent.width)
                }
            };
            let end = text.chars().count();
            (one.range(), text, end..end)
        });
    }

    /// Makes the lines comments, or normal again if all of them are.
    pub fn toggle_comment(&mut self, line_mark: &str, block: Option<(&str, &str)>) {
        if line_mark.is_empty() {
            if let Some((open, close)) = block {
                self.toggle_block(open, close);
            }
            return;
        }
        let lines: Vec<usize> = (self.all_lines().into_iter())
            .filter(|line| self.line(*line).chars().any(|char| !char.is_whitespace()))
            .collect();
        let text = |line: usize| self.line(line).to_string();
        let commented = |line: &usize| text(*line).trim_start().starts_with(line_mark);
        if lines.iter().all(commented) {
            let mark = line_mark.chars().count();
            return self.change_starts(|buffer, line| {
                let text = buffer.line(line).to_string();
                let space = text.chars().take_while(|char| char.is_whitespace()).count();
                let rest: String = text.chars().skip(space).collect();
                match rest.strip_prefix(line_mark) {
                    Some(rest) => {
                        let gap = usize::from(rest.starts_with(' '));
                        (space..space + mark + gap, String::new())
                    }
                    None => (0..0, String::new()),
                }
            });
        }
        // All at the same column, so that the shape of the code stays.
        let spaces = |line: &usize| self.space_before(*line).chars().count();
        let column = lines.iter().map(spaces).min().unwrap_or(0);
        self.change_starts(|_, line| match lines.contains(&line) {
            true => (column..column, format!("{line_mark} ")),
            false => (0..0, String::new()),
        });
    }

    fn toggle_block(&mut self, open: &str, close: &str) {
        self.at_each(Kind::Other, |buffer, one| {
            let range = match one.is_empty() {
                true => {
                    let line = buffer.line_of(one.head);
                    let space = buffer.space_before(line).chars().count();
                    buffer.line_start(line) + space..buffer.line_end(line)
                }
                false => one.range(),
            };
            let text = buffer.slice(range.clone());
            let inside = (text.strip_prefix(open)).and_then(|text| text.strip_suffix(close));
            let new = match inside {
                Some(inside) => inside.trim().to_string(),
                None => format!("{open} {text} {close}"),
            };
            let end = new.chars().count();
            (range, new, 0..end)
        });
    }

    /// Moves the lines up or down past the next one.
    pub fn move_lines(&mut self, down: bool) {
        let one = self.main();
        let lines = self.lines_of(one);
        if (down && lines.end >= self.lines()) || (!down && lines.start == 0) {
            return;
        }
        let other = if down { lines.end } else { lines.start - 1 };
        let range = match down {
            true => self.line_start(lines.start)..self.line_end(other),
            false => self.line_start(other)..self.line_end(lines.end - 1),
        };
        let moved = self.slice(self.line_start(lines.start)..self.line_end(lines.end - 1));
        let passed = self.line(other).to_string();
        let far = passed.chars().count() as isize + 1;
        let (text, by) = match down {
            true => (format!("{passed}\n{moved}"), far),
            false => (format!("{moved}\n{passed}"), -far),
        };
        let shift = |place: usize| (place as isize + by).max(0) as usize;
        let after = Selection::new(shift(one.anchor), shift(one.head));
        self.apply(vec![(range, text)], Kind::Other, vec![after]);
    }

    /// Copies the lines above or below.
    pub fn copy_lines(&mut self, down: bool) {
        let one = self.main();
        let lines = self.lines_of(one);
        let (start, end) = (self.line_start(lines.start), self.line_end(lines.end - 1));
        let text = self.slice(start..end);
        let by = match down {
            true => text.chars().count() + 1,
            false => 0,
        };
        let after = Selection::new(one.anchor + by, one.head + by);
        self.apply(
            vec![(end..end, format!("\n{text}"))],
            Kind::Other,
            vec![after],
        );
    }

    pub fn delete_lines(&mut self) {
        let mut parts: Vec<(Range<usize>, String)> = Vec::new();
        for line in self.all_lines() {
            let last = line + 1 >= self.lines();
            let start = self.line_start(line);
            let range = match last {
                // The last line has no break behind it, but one before it.
                true => start.saturating_sub(1)..self.len(),
                false => start..self.line_start(line + 1),
            };
            let from = parts.last().map_or(0, |(range, _)| range.end);
            parts.push((range.start.max(from)..range.end, String::new()));
        }
        let first = parts.first().map_or(0, |(range, _)| range.start);
        self.apply(parts, Kind::Other, vec![Selection::at(first)]);
    }

    /// What is selected, or whole lines where nothing is.
    pub fn copied(&self) -> String {
        let parts = self.sorted().into_iter().map(|one| match one.is_empty() {
            true => {
                let line = self.line_of(one.head);
                format!("{}\n", self.line(line))
            }
            false => self.slice(one.range()),
        });
        let parts: Vec<String> = parts.collect();
        match self.selections.iter().all(|one| !one.is_empty()) {
            true => parts.join("\n"),
            false => parts.concat(),
        }
    }

    pub fn cut(&mut self) {
        match self.selections.iter().all(Selection::is_empty) {
            true => self.delete_lines(),
            false => self.at_each(Kind::Other, |_, one| (one.range(), String::new(), 0..0)),
        }
    }

    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n");
        // One line for each cursor, if it fits exactly.
        let lines: Vec<&str> = text.lines().collect();
        if self.selections.len() > 1 && lines.len() == self.selections.len() {
            let mut lines = lines.into_iter();
            return self.at_each(Kind::Other, |_, one| {
                let line = lines.next().unwrap_or("");
                let end = line.chars().count();
                (one.range(), line.into(), end..end)
            });
        }
        // A whole line goes above the current one.
        let whole = text.ends_with('\n') && text.matches('\n').count() == 1;
        if whole && self.selections.len() == 1 && self.main().is_empty() {
            let place = self.main().head;
            let start = self.line_start(self.line_of(place));
            let count = text.chars().count();
            let after = vec![Selection::at(place + count)];
            return self.apply(vec![(start..start, text)], Kind::Other, after);
        }
        self.end_step();
        self.insert(&text);
        self.end_step();
    }

    // Moving

    fn go(&self, one: Selection, way: Move) -> Selection {
        let at = one.head;
        let (line, column) = self.position(at);
        let mut wanted = None;
        let head = match way {
            Move::Left => at.saturating_sub(1),
            Move::Right => (at + 1).min(self.len()),
            Move::WordLeft => self.word_edge(at, false),
            Move::WordRight => self.word_edge(at, true),
            Move::Lines(by) => {
                let goal = one.wanted.unwrap_or_else(|| self.column_of(at));
                wanted = Some(goal);
                let to = line as isize + by;
                match to {
                    to if to < 0 => 0,
                    to if to as usize >= self.lines() => self.len(),
                    to => self.at_column(to as usize, goal),
                }
            }
            Move::LineStart => {
                let space = self.space_before(line).chars().count();
                self.line_start(line) + if column == space { 0 } else { space }
            }
            Move::LineEnd => self.line_end(line),
            Move::FileStart => 0,
            Move::FileEnd => self.len(),
        };
        Selection {
            anchor: at,
            head,
            wanted,
        }
    }

    pub fn move_all(&mut self, way: Move, select: bool) {
        let moved = self.selections.iter().map(|one| {
            let mut to = self.go(*one, way);
            // Without Shift, left and right only leave the selection.
            if !select && !one.is_empty() {
                match way {
                    Move::Left => to.head = one.range().start,
                    Move::Right => to.head = one.range().end,
                    _ => {}
                }
            }
            to.anchor = if select { one.anchor } else { to.head };
            to
        });
        self.selections = moved.collect();
        self.tidy();
        self.end_step();
    }

    /// The next place where a word starts or ends.
    fn word_edge(&self, from: usize, forward: bool) -> usize {
        let mut at = from;
        let next = |at: usize| match forward {
            true => self.char(at),
            false => at.checked_sub(1).and_then(|at| self.char(at)),
        };
        let step = |at: usize| if forward { at + 1 } else { at - 1 };
        // Over the space, but only one line at a time.
        let mut crossed = false;
        while let Some(char) = next(at).filter(|char| class(*char) == 0) {
            if char == '\n' {
                if crossed || at != from {
                    return at;
                }
                crossed = true;
            }
            at = step(at);
        }
        let Some(kind) = next(at).map(class) else {
            return at;
        };
        while next(at).is_some_and(|char| class(char) == kind && kind != 0) {
            at = step(at);
        }
        at
    }

    /// The word at this place.
    pub fn word_at(&self, place: usize) -> Range<usize> {
        let kind_at = |at: usize| self.char(at).filter(|char| *char != '\n').map(class);
        let before = place.checked_sub(1).and_then(kind_at);
        // Between two things, a word is meant and not the space.
        let Some(kind) = kind_at(place).max(before) else {
            return place..place;
        };
        let (mut start, mut end) = (place, place);
        while start > 0 && kind_at(start - 1) == Some(kind) {
            start -= 1;
        }
        while kind_at(end) == Some(kind) {
            end += 1;
        }
        start..end
    }

    /// The beginning of a word that is just being typed.
    pub fn typed_word(&self) -> Range<usize> {
        let at = self.main().head;
        let mut start = at;
        while start > 0 && self.char(start - 1).is_some_and(|char| class(char) == 2) {
            start -= 1;
        }
        start..at
    }

    pub fn select_all(&mut self) {
        self.selections = vec![Selection::new(0, self.len())];
    }

    /// The whole line, and with every further use one more.
    pub fn select_line(&mut self) {
        for index in 0..self.selections.len() {
            let range = self.selections[index].range();
            let start = self.line_start(self.line_of(range.start));
            let end = self.line_start(self.line_of(range.end) + 1).min(self.len());
            self.selections[index] = Selection::new(start, end);
        }
        self.tidy();
    }

    pub fn add_cursor(&mut self, place: usize) {
        // A second click takes it away again.
        let at = |one: &Selection| one.is_empty() && one.head == place;
        match self.selections.iter().position(at) {
            Some(index) if self.selections.len() > 1 => {
                self.selections.remove(index);
            }
            _ => self.selections.push(Selection::at(place)),
        }
        self.tidy();
    }

    /// One more cursor in the line above or below.
    pub fn add_cursor_line(&mut self, down: bool) {
        let mut all = self.sorted();
        let edge = if down { all.pop() } else { Some(all.remove(0)) };
        if let Some(edge) = edge {
            let new = self.go(edge, Move::Lines(if down { 1 } else { -1 }));
            let line = |place| self.line_of(place);
            if line(new.head) != line(edge.head) {
                let new = Selection {
                    anchor: new.head,
                    ..new
                };
                self.selections.push(new);
                self.tidy();
            }
        }
    }

    /// Selects the word, and then the next place with the same text, too.
    pub fn select_next(&mut self) {
        let main = self.main();
        if main.is_empty() {
            let word = self.word_at(main.head);
            self.selections.pop();
            self.selections.push(Selection::new(word.start, word.end));
            return self.tidy();
        }
        let text = self.slice(main.range());
        let after = self.selections.iter().map(|one| one.range().end).max();
        let after = after.unwrap_or(0);
        let place = self
            .find(&text, after..self.len())
            .or_else(|| self.find(&text, 0..after));
        if let Some(place) = place {
            let taken = |one: &Selection| one.range().start == place;
            if !self.selections.iter().any(taken) {
                let end = place + text.chars().count();
                self.selections.push(Selection::new(place, end));
                self.tidy();
            }
        }
    }

    /// Every place with the same text.
    pub fn select_same(&mut self) {
        let main = self.main();
        let range = match main.is_empty() {
            true => self.word_at(main.head),
            false => main.range(),
        };
        let text = self.slice(range);
        let count = text.chars().count();
        if count == 0 {
            return;
        }
        let mut all = Vec::new();
        let mut from = 0;
        while let Some(place) = self.find(&text, from..self.len()) {
            all.push(Selection::new(place, place + count));
            from = place + count;
        }
        self.selections = all;
        self.tidy();
    }

    fn find(&self, text: &str, range: Range<usize>) -> Option<usize> {
        let part = self.slice(range.clone());
        let at = part.find(text)?;
        Some(range.start + part[..at].chars().count())
    }

    /// Selects a bit more: the word, what is in the brackets, or everything.
    pub fn select_more(&mut self) {
        let one = self.main();
        let range = one.range();
        let word = self.word_at(one.head);
        let larger =
            |new: &Range<usize>| new.start <= range.start && new.end >= range.end && *new != range;
        let new = match larger(&word) {
            true => word,
            false => self.block_around(range.clone()).unwrap_or(0..self.len()),
        };
        self.selections = vec![Selection::new(new.start, new.end)];
    }

    /// First the inside of the brackets around it, then with the brackets.
    fn block_around(&self, range: Range<usize>) -> Option<Range<usize>> {
        let mut at = range.start;
        let mut open = Vec::new();
        while at > 0 {
            at -= 1;
            let Some(char) = self.char(at) else { break };
            if matches!(char, ')' | ']' | '}') {
                open.push(char);
            } else if let Some((_, close)) = PAIRS[..3].iter().find(|(one, _)| *one == char)
                && open.pop() != Some(*close)
            {
                let end = self.partner(at)?;
                let inside = at + 1..end;
                return Some(match inside == range {
                    true => at..end + 1,
                    false if end >= range.end => inside,
                    false => continue,
                });
            }
        }
        None
    }

    /// The bracket that belongs to the one at this place.
    pub fn partner(&self, place: usize) -> Option<usize> {
        let char = self.char(place)?;
        let pairs = &PAIRS[..3];
        let find = |same: char, other: char, forward: bool| {
            let mut depth = 0usize;
            // A very long file shouldn't make every key slow.
            let far = 200_000;
            let step = |chars: &mut dyn Iterator<Item = char>| {
                for (index, char) in chars.take(far).enumerate() {
                    if char == same {
                        depth += 1;
                    } else if char == other {
                        depth -= 1;
                        if depth == 0 {
                            return Some(index);
                        }
                    }
                }
                None
            };
            let mut step = step;
            match forward {
                true => step(&mut self.text.chars_at(place)).map(|index| place + index),
                false => {
                    let mut chars = self.text.chars_at(place + 1);
                    let mut back = std::iter::from_fn(|| chars.prev());
                    step(&mut back).map(|index| place - index)
                }
            }
        };
        if let Some((open, close)) = pairs.iter().find(|(open, _)| *open == char) {
            return find(*open, *close, true);
        }
        let (open, close) = pairs.iter().find(|(_, close)| *close == char)?;
        find(*close, *open, false)
    }

    /// The two brackets at the cursor.
    pub fn brackets(&self) -> Option<(usize, usize)> {
        let at = self.main().head;
        let before = at.checked_sub(1);
        [Some(at), before]
            .into_iter()
            .flatten()
            .find_map(|place| Some((place, self.partner(place)?)))
    }

    /// Tidies up before saving. Tells whether something changed.
    pub fn clean(&mut self, trailing: bool, last_line: bool) {
        let mut parts = Vec::new();
        if trailing {
            for line in 0..self.lines() {
                let text = self.line(line);
                let count = text.len_chars();
                let mut chars = text.chars_at(count);
                let mut spaces = 0;
                while chars.prev().is_some_and(|char| matches!(char, ' ' | '\t')) {
                    spaces += 1;
                }
                if spaces > 0 {
                    let end = self.line_end(line);
                    parts.push((end - spaces..end, String::new()));
                }
            }
        }
        let len = self.len();
        if last_line && len > 0 && self.char(len - 1) != Some('\n') {
            match parts.last_mut() {
                Some((range, text)) if range.end == len => text.push('\n'),
                _ => parts.push((len..len, "\n".into())),
            }
        }
        if parts.is_empty() {
            return;
        }
        let positions: Vec<_> = (self.selections.iter())
            .map(|one| (self.position(one.anchor), self.position(one.head)))
            .collect();
        self.apply(parts, Kind::Other, self.selections.clone());
        let place = |(line, column)| self.place(line, column);
        let back = positions.into_iter();
        self.selections = back
            .map(|(anchor, head)| Selection::new(place(anchor), place(head)))
            .collect();
        self.tidy();
    }
}

/// 0 is space, 1 other characters, 2 words.
fn class(char: char) -> u8 {
    match char {
        char if char.is_whitespace() => 0,
        char if char.is_alphanumeric() || char == '_' => 2,
        _ => 1,
    }
}

/// How many columns a character takes.
pub fn width(char: char, column: usize, tab: usize) -> usize {
    match char {
        '\t' => tab - column % tab,
        ' '..='~' => 1,
        char => char.width().unwrap_or(1).max(1),
    }
}

/// What most lines of a file start with.
fn find_indent(text: &str) -> Option<Indent> {
    let mut tabs = 0;
    let mut spaces = [0usize; 9];
    let mut last = 0usize;
    for line in text.lines().take(2000) {
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let count = line.len() - line.trim_start_matches(' ').len();
        // The step from one line to the next tells the width.
        let step = count.abs_diff(last);
        if (2..=8).contains(&step) && count > 0 {
            spaces[step] += 1;
        }
        last = count;
    }
    let (width, count) = (spaces.iter().enumerate())
        .max_by_key(|(width, count)| (**count, std::cmp::Reverse(*width)))?;
    match tabs > *count {
        true => Some(Indent {
            tabs: true,
            width: 4,
        }),
        false if *count > 0 => Some(Indent { tabs: false, width }),
        false => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(text: &str) -> Buffer {
        let usual = Indent {
            tabs: false,
            width: 4,
        };
        // "|" is the cursor, and "<" where a selection starts.
        let plain = text.replace(['|', '<'], "");
        let mut buffer = Buffer::new(&plain, usual);
        buffer.indent = usual;
        let (mut place, mut anchor) = (0, None);
        buffer.selections.clear();
        for char in text.chars() {
            match char {
                '<' => anchor = Some(place),
                '|' => {
                    let from = anchor.take().unwrap_or(place);
                    buffer.selections.push(Selection::new(from, place));
                }
                _ => place += 1,
            }
        }
        if buffer.selections.is_empty() {
            buffer.selections.push(Selection::at(0));
        }
        buffer
    }

    fn shown(buffer: &Buffer) -> String {
        let mut marks: Vec<(usize, char)> = Vec::new();
        for one in &buffer.selections {
            if !one.is_empty() {
                marks.push((one.anchor, '<'));
            }
            marks.push((one.head, '|'));
        }
        marks.sort();
        let mut chars: Vec<char> = buffer.text.chars().collect();
        for (place, mark) in marks.into_iter().rev() {
            chars.insert(place, mark);
        }
        chars.into_iter().collect()
    }

    #[test]
    fn typing_and_undo() {
        let mut b = buffer("ab|c");
        b.type_char('x', true);
        b.type_char('y', true);
        assert_eq!(shown(&b), "abxy|c");
        assert!(b.is_changed());
        // Both letters at once.
        b.undo();
        assert_eq!(shown(&b), "ab|c");
        assert!(!b.is_changed());
        b.redo();
        assert_eq!(shown(&b), "abxy|c");
        b.now_saved();
        assert!(!b.is_changed());
        b.undo();
        assert!(b.is_changed());
    }

    #[test]
    fn several_cursors() {
        let mut b = buffer("a|\nb|\nč|");
        b.insert("--");
        assert_eq!(shown(&b), "a--|\nb--|\nč--|");
        b.delete(Move::Left, true);
        assert_eq!(shown(&b), "a-|\nb-|\nč-|");
        b.undo();
        b.undo();
        assert_eq!(shown(&b), "a|\nb|\nč|");
        // Cursors that meet become one.
        b.move_all(Move::FileEnd, false);
        assert_eq!(shown(&b), "a\nb\nč|");
        let mut b = buffer("one| one| x");
        b.delete(Move::WordLeft, true);
        assert_eq!(b.text.to_string(), "  x");
    }

    #[test]
    fn pairs() {
        let mut b = buffer("f| ");
        b.type_char('(', true);
        assert_eq!(shown(&b), "f(|) ");
        b.type_char(')', true);
        assert_eq!(shown(&b), "f()| ");
        let mut b = buffer("(|)");
        b.delete(Move::Left, true);
        assert_eq!(shown(&b), "|");
        let mut b = buffer("a <word| b");
        b.type_char('"', true);
        assert_eq!(shown(&b), "a \"<word|\" b");
        let mut b = buffer("don|");
        b.type_char('\'', true);
        assert_eq!(shown(&b), "don'|");
        let mut b = buffer("|word");
        b.type_char('(', true);
        assert_eq!(shown(&b), "(|word");
    }

    #[test]
    fn new_lines() {
        let mut b = buffer("    if x {|}");
        b.new_line();
        assert_eq!(shown(&b), "    if x {\n        |\n    }");
        let mut b = buffer("  a|b");
        b.new_line();
        assert_eq!(shown(&b), "  a\n  |b");
        let mut b = buffer("  a|b\nc");
        b.open_line(false);
        assert_eq!(shown(&b), "  ab\n  |\nc");
        let mut b = buffer("  a|b\nc");
        b.open_line(true);
        assert_eq!(shown(&b), "  |\n  ab\nc");
    }

    #[test]
    fn indentation() {
        let mut b = buffer("a\n<b\nc|\nd");
        b.tab();
        assert_eq!(shown(&b), "a\n    <b\n    c|\nd");
        b.outdent_lines();
        assert_eq!(shown(&b), "a\n<b\nc|\nd");
        let mut b = buffer("ab|");
        b.tab();
        assert_eq!(shown(&b), "ab  |");
        let mut b = buffer("        |x");
        b.delete(Move::Left, true);
        assert_eq!(shown(&b), "    |x");
        let spaces = find_indent("a\n  b\n  c\n    d\n  e\n");
        assert_eq!(
            spaces,
            Some(Indent {
                tabs: false,
                width: 2
            })
        );
        assert!(find_indent("a\n\tb\n").unwrap().tabs);
        assert_eq!(find_indent("a\nb"), None);
    }

    #[test]
    fn comments() {
        let mut b = buffer("  <a\n\n    b|");
        b.toggle_comment("//", None);
        assert_eq!(b.text.to_string(), "  // a\n\n  //   b");
        b.toggle_comment("//", None);
        assert_eq!(b.text.to_string(), "  a\n\n    b");
        let mut b = buffer("  <p>|");
        b.toggle_comment("", Some(("<!--", "-->")));
        assert_eq!(b.text.to_string(), "  <!-- p> -->");
    }

    #[test]
    fn whole_lines() {
        let mut b = buffer("a\nb|\nc");
        b.move_lines(true);
        assert_eq!(shown(&b), "a\nc\nb|");
        b.move_lines(true);
        b.move_lines(false);
        b.move_lines(false);
        assert_eq!(shown(&b), "b|\na\nc");
        b.copy_lines(true);
        assert_eq!(shown(&b), "b\nb|\na\nc");
        b.delete_lines();
        assert_eq!(shown(&b), "b\n|a\nc");
        b.move_all(Move::FileEnd, false);
        b.delete_lines();
        assert_eq!(b.text.to_string(), "b\na");
        let mut b = buffer("one\ntw|o");
        let copied = b.copied();
        assert_eq!(copied, "two\n");
        b.paste(&copied);
        assert_eq!(shown(&b), "one\ntwo\ntw|o");
    }

    #[test]
    fn moving() {
        let mut b = buffer("let some_word = 5;\n\n  x|");
        b.move_all(Move::WordLeft, false);
        b.move_all(Move::LineStart, false);
        assert_eq!(shown(&b), "let some_word = 5;\n\n|  x");
        b.move_all(Move::FileStart, false);
        b.move_all(Move::WordRight, false);
        b.move_all(Move::WordRight, false);
        assert_eq!(shown(&b), "let some_word| = 5;\n\n  x");
        // Up and down come back to the same column.
        b.move_all(Move::Lines(1), false);
        b.move_all(Move::Lines(1), false);
        b.move_all(Move::Lines(-2), false);
        assert_eq!(shown(&b), "let some_word| = 5;\n\n  x");
        b.move_all(Move::Lines(-1), true);
        assert_eq!(b.main().range(), 0..13);
    }

    #[test]
    fn columns() {
        let mut b = buffer("\tx漢y");
        b.indent.width = 4;
        assert_eq!(b.column_of(1), 4);
        assert_eq!(b.column_of(3), 7);
        assert_eq!(b.at_column(0, 7), 3);
        assert_eq!(b.at_column(0, 1), 0);
        assert_eq!(b.at_column(0, 99), 4);
    }

    #[test]
    fn same_words() {
        let mut b = buffer("ab| cd ab\nab");
        b.select_next();
        b.select_next();
        assert_eq!(b.selections.len(), 2);
        b.select_same();
        assert_eq!(b.selections.len(), 3);
        b.insert("x");
        assert_eq!(b.text.to_string(), "x cd x\nx");
    }

    #[test]
    fn brackets() {
        let mut b = buffer("f(a, [b|], c)");
        assert_eq!(b.brackets(), Some((7, 5)));
        b.move_all(Move::Left, false);
        b.select_more();
        assert_eq!(b.slice(b.main().range()), "b");
        b.select_more();
        assert_eq!(b.slice(b.main().range()), "[b]");
        b.select_more();
        assert_eq!(b.slice(b.main().range()), "a, [b], c");
    }

    #[test]
    fn new_text() {
        let mut b = buffer("one\ntwo|\nthree\n");
        b.take_changed();
        b.set_text("one\ntwo\n3\n");
        assert_eq!(shown(&b), "one\ntwo|\n3\n");
        assert_eq!(b.take_changed(), Some(2));
        b.set_text("aa");
        b.set_text("aaa");
        assert_eq!(b.text.to_string(), "aaa");
        b.reload("");
        assert!(!b.is_changed() && b.len() == 0);
        b.undo();
        assert_eq!(b.text.to_string(), "aaa");
    }

    #[test]
    fn cleaning() {
        let mut b = buffer("a  \n|b\t");
        b.clean(true, true);
        assert_eq!(shown(&b), "a\n|b\n");
        let b = Buffer::new("a\r\nb", b.indent);
        assert_eq!(b.lines(), 2);
        assert_eq!(b.contents(), "a\r\nb");
    }
}
