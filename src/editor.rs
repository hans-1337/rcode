// SPDX-License-Identifier: GPL-3.0-only

//! Draws the text of a file and handles the mouse in it.
//!
//! Every line that can be seen is a finished picture. It is only drawn again if
//! something in it looks different, so scrolling is just copying pictures.

use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    time::{Duration, Instant},
};

use rusty_ui::{
    canvas::{Cell, Fonts, Rect},
    theme::{Color, mix, with_opacity},
    tiny_skia::Pixmap,
    ui::{Button, Ui},
    window::{CursorIcon, Win},
};

use crate::{
    buffer::{Selection, width},
    document::Document,
    highlight::Span,
    project::Mark,
};

/// How the text looks: from the settings and the theme.
#[derive(Clone)]
pub struct Style {
    pub size: f32,
    pub line_height: f32,
    pub numbers: bool,
    pub guides: bool,
    pub current_line: bool,
    pub blink: bool,
    pub wide_cursor: bool,
    /// Lines per step of the mouse wheel.
    pub background: Color,
    pub text: Color,
    pub dim: Color,
    pub accent: Color,
    pub selection: Color,
}

pub const ADDED: Color = [0x4c, 0xb0, 0x6a, 0xff];
pub const CHANGED: Color = [0x4c, 0x9c, 0xe0, 0xff];
pub const REMOVED: Color = [0xe0, 0x55, 0x5f, 0xff];
pub const WARNING: Color = [0xe0, 0xa8, 0x30, 0xff];

/// What this module remembers about a file.
#[derive(Default)]
pub struct Sight {
    slots: Vec<Slot>,
    /// How many columns are left out on the left.
    pub sideways: usize,
    /// Pixels that weren't a whole column yet.
    rest: f32,
    /// Scroll to the cursor the next time.
    pub follow: Follow,
    /// How many lines fit on the screen.
    pub fits: usize,
    /// The first line that can be seen.
    pub first: usize,
    /// The mouse selects by letters, words or lines, from here.
    selecting: Option<(u32, Range<usize>)>,
    pub typed: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Follow {
    #[default]
    No,
    /// Only as far as needed.
    Near,
    /// To the middle, after a jump.
    Middle,
}

#[derive(Default)]
struct Slot {
    key: u64,
    picture: Option<Pixmap>,
}

/// What the mouse did, for the window to handle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clicked {
    Text,
    Menu(f32, f32),
    /// With Ctrl: where is this made?
    Definition,
}

/// Things to show that don't belong to the text.
pub struct Extra<'a> {
    /// What was searched, sorted, and which one is the current.
    pub found: &'a [Range<usize>],
    pub problems: &'a BTreeMap<usize, bool>,
    pub marks: &'a BTreeMap<usize, Mark>,
    pub focused: bool,
    pub cursor_on: bool,
}

/// One line as it is drawn. Everything in it goes into the key.
#[derive(Hash)]
struct Line<'a> {
    number: Option<usize>,
    current: bool,
    mark: Option<Mark>,
    problem: Option<bool>,
    text: &'a str,
    spans: &'a [Span],
    /// Columns that have another color behind them.
    behind: Vec<(usize, usize, Color)>,
    guides: Vec<usize>,
    sideways: usize,
    tab: usize,
}

struct Paper<'a> {
    cell: Cell,
    height: i32,
    /// Where the text starts.
    gutter: i32,
    size: f32,
    style: &'a Style,
}

pub fn draw(
    ui: &mut Ui,
    win: &mut Win,
    doc: &mut Document,
    area: Rect,
    style: &Style,
    fonts: &mut Fonts,
    extra: Extra,
) -> Option<Clicked> {
    let scale = ui.scale();
    let size = style.size * scale;
    let mut cell = fonts.cell(size);
    let natural = cell.height;
    cell.height = (natural * style.line_height).round().max(4.0);
    cell.baseline += ((cell.height - natural) / 2.0).round();
    let height = cell.height / scale;
    let columns_for_number = doc.buffer.lines().to_string().len().max(3);
    let gutter = match style.numbers {
        true => (columns_for_number as f32 + 2.5) * cell.width,
        false => cell.width * 1.5,
    }
    .round();
    let paper = Paper {
        cell,
        height: cell.height as i32,
        gutter: gutter as i32,
        size,
        style,
    };
    let name = ("text", doc.id);
    let lines = doc.buffer.lines();
    // The last line can go up to the top, but not further.
    let total = lines as f32 * height + (area.h - height).max(0.0) * 0.6;
    let fits = ((area.h / height) as usize).max(1);
    // The panel opened: what was being written stays in sight.
    if fits < doc.sight.fits && doc.sight.follow == Follow::No {
        let line = doc.buffer.line_of(doc.buffer.main().head);
        if (doc.sight.first..doc.sight.first + doc.sight.fits).contains(&line) {
            doc.sight.follow = Follow::Near;
        }
    }
    doc.sight.fits = fits;

    let head = doc.buffer.main().head;
    let shown_columns = (((area.w * scale - gutter) / cell.width) as usize)
        .saturating_sub(2)
        .max(1);
    if doc.sight.follow != Follow::No {
        let line = doc.buffer.line_of(head) as f32;
        let (top, bottom) = match doc.sight.follow {
            Follow::Middle => {
                let now = ui.scroll_position(name);
                let visible = line * height > now + height && (line + 2.0) * height < now + area.h;
                match visible {
                    true => (line, line + 1.0),
                    false => (
                        line - doc.sight.fits as f32 * 0.4,
                        line + doc.sight.fits as f32 * 0.6,
                    ),
                }
            }
            _ => (line - 1.0, line + 2.0),
        };
        ui.scroll_to(name, area.h, (top * height).max(0.0), bottom * height);
        ui.memory.moving = true;
        let column = doc.buffer.column_of(head);
        let sideways = &mut doc.sight.sideways;
        if column < *sideways + 2 {
            *sideways = column.saturating_sub(4);
        } else if column > *sideways + shown_columns {
            *sideways = column - shown_columns;
        }
        if column < shown_columns && column < 4 + *sideways {
            *sideways = 0;
        }
        doc.sight.follow = Follow::No;
    }
    // Shift with the wheel goes sideways.
    let over = ui.memory.mouse.is_some_and(|mouse| area.contains(mouse));
    if over && ui.input.shift && ui.input.scroll != 0.0 {
        let all = doc.sight.rest + std::mem::take(&mut ui.input.scroll) * scale / cell.width;
        doc.sight.rest = all.fract();
        let to = doc.sight.sideways as f32 + all.trunc();
        doc.sight.sideways = to.clamp(0.0, 4000.0) as usize;
    }

    ui.begin_scroll(name, area);
    let top = (ui.scroll_position(name) as f64 * scale as f64).round() as i64;
    let first = (top / cell.height as i64) as usize;
    let count = (area.h * scale / cell.height).ceil() as usize + 1;
    let last = (first + count).min(lines);
    doc.sight.first = first.min(lines - 1);
    let clicked = mouse(ui, win, doc, area, &paper, top);

    let current = doc.buffer.line_of(doc.buffer.main().head);
    let pixels = ((area.w * scale).round() as u32).max(1);
    if doc.sight.slots.len() != count + 1 {
        doc.sight.slots.resize_with(count + 1, Slot::default);
    }
    let mut selected: Vec<Range<usize>> = (doc.buffer.selections.iter())
        .filter(|one| !one.is_empty())
        .map(Selection::range)
        .collect();
    selected.sort_by_key(|range| range.start);
    let brackets = doc.buffer.brackets().filter(|_| extra.focused);
    ui.fill(area, 0.0, style.background);
    let mut text = String::new();
    for index in first..last {
        let start = doc.buffer.line_start(index);
        let end = doc.buffer.line_end(index);
        text.clear();
        // Nothing of an endless line can be seen after this.
        let most = doc.sight.sideways + shown_columns * 2 + 8;
        text.extend(doc.buffer.line(index).chars().take(most));
        let mut behind = Vec::new();
        let mut add = |range: Range<usize>, color: Color, past: bool| {
            let (from, to) = (range.start.max(start), range.end.min(end));
            if from > to || range.end < start || range.start > end {
                return;
            }
            let column = |place: usize| column_in(&text, place - start, doc.buffer.indent.width);
            // The line break counts as one column.
            let more = usize::from(past && range.end > end);
            if from < to || more > 0 {
                behind.push((column(from), column(to) + more, color));
            }
        };
        let from = extra.found.partition_point(|range| range.end < start);
        for range in extra.found[from..]
            .iter()
            .take_while(|range| range.start <= end)
        {
            add(range.clone(), with_opacity(WARNING, 0.35), false);
        }
        for range in &selected {
            add(range.clone(), style.selection, true);
        }
        if let Some((one, two)) = brackets {
            for place in [one, two] {
                add(place..place + 1, with_opacity(style.text, 0.2), false);
            }
        }
        let guides = match style.guides {
            true => guides(doc, index, &text),
            false => Vec::new(),
        };
        let line = Line {
            number: style.numbers.then_some(index + 1),
            current: index == current && extra.focused,
            mark: extra.marks.get(&index).copied(),
            problem: extra.problems.get(&index).copied(),
            text: &text,
            spans: doc.highlight.line(index).unwrap_or(&[]),
            behind,
            guides,
            sideways: doc.sight.sideways,
            tab: doc.buffer.indent.width,
        };
        let mut hash = DefaultHasher::new();
        (&line, pixels, paper.height, paper.gutter, size.to_bits()).hash(&mut hash);
        (style.background, style.text, style.dim, style.current_line).hash(&mut hash);
        let key = hash.finish();
        let slot = &mut doc.sight.slots[index % (count + 1)];
        let fits =
            |picture: &Pixmap| (picture.width(), picture.height()) == (pixels, paper.height as u32);
        if slot.key != key || !slot.picture.as_ref().is_some_and(fits) {
            let old = slot.picture.take().filter(fits);
            let Some(mut picture) = old.or_else(|| Pixmap::new(pixels, paper.height as u32)) else {
                continue;
            };
            paint(&mut picture, &line, &paper, fonts, columns_for_number);
            slot.key = key;
            slot.picture = Some(picture);
        }
        let y = area.y + ((index as i64 * cell.height as i64 - top) as f32) / scale;
        if let Some(picture) = &slot.picture {
            ui.canvas().0.replace(area.x, y, picture);
        }
    }

    // The cursors blink, so they aren't in the pictures.
    let on = extra.cursor_on || !style.blink;
    if extra.focused && on {
        for one in &doc.buffer.selections {
            let line = doc.buffer.line_of(one.head);
            let column = doc.buffer.column_of(one.head);
            if !(first..last).contains(&line) || column < doc.sight.sideways {
                continue;
            }
            let x = area.x + (gutter + (column - doc.sight.sideways) as f32 * cell.width) / scale;
            let y = area.y + ((line as i64 * cell.height as i64 - top) as f32) / scale;
            let (wide, color) = match style.wide_cursor {
                true => (cell.width / scale, with_opacity(style.accent, 0.5)),
                false => (2.0, style.accent),
            };
            ui.fill(
                Rect::new(
                    x - if style.wide_cursor { 0.0 } else { 1.0 },
                    y,
                    wide,
                    height,
                ),
                0.0,
                color,
            );
        }
    }
    ui.end_scroll(area.y - top as f32 / scale + total);
    clicked
}

/// Where the main cursor is on the screen, to put a list next to it.
pub fn cursor_place(ui: &Ui, doc: &Document, area: Rect, style: &Style, fonts: &Fonts) -> Rect {
    let scale = ui.scale();
    let cell = fonts.cell(style.size * scale);
    let height = (cell.height * style.line_height).round().max(4.0) / scale;
    let digits = doc.buffer.lines().to_string().len().max(3) as f32;
    let gutter = if style.numbers { digits + 2.5 } else { 1.5 };
    let place = doc.buffer.typed_word().start;
    let column = doc
        .buffer
        .column_of(place)
        .saturating_sub(doc.sight.sideways) as f32;
    let line = doc.buffer.line_of(place) as f32;
    let top = ui.scroll_position(("text", doc.id));
    Rect::new(
        area.x + (gutter + column) * cell.width / scale,
        area.y + line * height - top,
        1.0,
        height,
    )
}

fn column_in(text: &str, count: usize, tab: usize) -> usize {
    let chars = text.chars().take(count);
    chars.fold(0, |column, char| column + width(char, column, tab))
}

/// Lines that show how deep the code is.
fn guides(doc: &Document, line: usize, text: &str) -> Vec<usize> {
    let step = doc.buffer.indent.width.max(1);
    let depth = |text: &str| {
        let space = text
            .chars()
            .take_while(|char| matches!(char, ' ' | '\t'))
            .count();
        column_in(text, space, step)
    };
    let columns = match text.trim().is_empty() {
        false => depth(text),
        // An empty line is as deep as those around it.
        true => {
            let lines = doc.buffer.lines();
            let full = |line: &usize| {
                doc.buffer
                    .line(*line)
                    .chars()
                    .any(|char| !char.is_whitespace())
            };
            let above = (line.saturating_sub(40)..line).rev().find(full);
            let below = (line + 1..(line + 40).min(lines)).find(full);
            let depth =
                |line: Option<usize>| line.map_or(0, |line| depth(&doc.buffer.space_before(line)));
            depth(above)
                .max(depth(below))
                .min(depth(below).max(depth(above).saturating_sub(1)))
        }
    };
    (0..columns).step_by(step).collect()
}

fn paint(picture: &mut Pixmap, line: &Line, paper: &Paper, fonts: &mut Fonts, digits: usize) {
    let style = paper.style;
    let (wide, high) = (picture.width() as i32, paper.height);
    let cell = paper.cell.width as i32;
    let data = picture.data_mut();
    let mut fill = |from: i32, to: i32, rows: Range<i32>, color: Color| {
        let (from, to) = (from.clamp(0, wide), to.clamp(0, wide));
        let [r, g, b, a] = color.map(u32::from);
        for row in rows.start.max(0)..rows.end.min(high) {
            let start = (row * wide * 4) as usize;
            let pixels = &mut data[start + from as usize * 4..start + to.max(from) as usize * 4];
            for pixel in pixels.chunks_exact_mut(4) {
                for (old, new) in pixel.iter_mut().zip([r, g, b, 255]) {
                    *old = ((*old as u32 * (255 - a) + new * a + 127) / 255) as u8;
                }
            }
        }
    };
    let background = match line.current && style.current_line {
        true => mix(style.background, style.text, 0.05),
        false => style.background,
    };
    fill(0, wide, 0..high, background);
    let place = |column: usize| paper.gutter + (column as i32 - line.sideways as i32) * cell;
    for column in &line.guides {
        let x = place(*column);
        if x >= paper.gutter {
            fill(x, x + 1, 0..high, with_opacity(style.text, 0.1));
        }
    }
    for (from, to, color) in &line.behind {
        fill(
            place(*from).max(paper.gutter),
            place(*to).max(paper.gutter),
            0..high,
            *color,
        );
    }
    let edge = paper.gutter - cell / 2;
    let bar = (cell / 3).max(2);
    match line.mark {
        Some(Mark::Added) => fill(edge - bar, edge, 0..high, ADDED),
        Some(Mark::Changed) => fill(edge - bar, edge, 0..high, CHANGED),
        Some(Mark::Removed) => fill(edge - bar * 2, edge, high - bar..high, REMOVED),
        None => {}
    }
    if let Some(error) = line.problem {
        let color = if error { REMOVED } else { WARNING };
        fill(0, bar, 0..high, color);
        fill(paper.gutter, wide, 0..high, with_opacity(color, 0.12));
    }

    let baseline = paper.cell.baseline as i32;
    if let Some(number) = line.number {
        let text = format!("{number:>digits$}");
        let color = if line.current { style.text } else { style.dim };
        for (index, char) in text.chars().enumerate() {
            let x = cell / 2 + index as i32 * cell;
            fonts.draw_char(
                data,
                (wide, high),
                char,
                false,
                paper.size,
                x,
                baseline,
                color,
            );
        }
    }
    let mut column = 0;
    let mut spans = line
        .spans
        .iter()
        .flat_map(|span| std::iter::repeat_n(span, span.length));
    for char in line.text.chars() {
        let span = spans.next();
        let start = column;
        column += width(char, column, line.tab);
        if start < line.sideways || char == ' ' || char == '\t' {
            continue;
        }
        let x = place(start);
        if x > wide {
            break;
        }
        // A character that can't be seen would hide a mistake.
        let char = if char.is_control() { '·' } else { char };
        let color = span.map_or(style.text, |span| span.color);
        let bold = span.is_some_and(|span| span.bold);
        fonts.draw_char(
            data,
            (wide, high),
            char,
            bold,
            paper.size,
            x,
            baseline,
            color,
        );
    }
}

fn mouse(
    ui: &mut Ui,
    win: &mut Win,
    doc: &mut Document,
    area: Rect,
    paper: &Paper,
    top: i64,
) -> Option<Clicked> {
    let response = ui.touch(("editor", doc.id), area);
    let scale = ui.scale();
    let mouse = ui.memory.mouse;
    if response.hovered
        && let Some((x, _)) = mouse
    {
        let on_text = (x - area.x) * scale > paper.gutter as f32;
        win.set_cursor(if on_text {
            CursorIcon::Text
        } else {
            CursorIcon::Default
        });
    }
    let place = |doc: &Document, (x, y): (f32, f32)| {
        let line = ((y - area.y) * scale) as i64 + top;
        let line = line.div_euclid(paper.height as i64).max(0) as usize;
        let column = ((x - area.x) * scale - paper.gutter as f32) / paper.cell.width;
        let column = column.max(0.0);
        // Half a letter further is the next one.
        let column = doc.sight.sideways + (column + 0.5) as usize;
        match line < doc.buffer.lines() {
            true => doc.buffer.at_column(line, column),
            false => doc.buffer.len(),
        }
    };
    let mut clicked = None;
    if response.hovered
        && let (Some(button), Some(at)) = (ui.input.press, mouse)
    {
        ui.memory.focus = None;
        let spot = place(doc, at);
        let in_gutter = (at.0 - area.x) * scale < paper.gutter as f32;
        match button {
            Button::Left => {
                clicked = Some(Clicked::Text);
                let clicks = if in_gutter {
                    3
                } else {
                    ui.input.clicks.clamp(1, 3)
                };
                let part = part_at(doc, spot, clicks);
                if ui.input.alt {
                    doc.buffer.add_cursor(spot);
                } else if ui.input.shift {
                    let anchor = doc.buffer.main().anchor;
                    doc.buffer.selections = vec![Selection::new(anchor, spot)];
                } else {
                    doc.buffer.selections = vec![Selection::new(part.start, part.end)];
                    if ui.input.ctrl {
                        clicked = Some(Clicked::Definition);
                    }
                }
                let from = match ui.input.shift {
                    true => {
                        let anchor = doc.buffer.main().anchor;
                        anchor..anchor
                    }
                    false => part,
                };
                doc.sight.selecting = (!ui.input.alt).then_some((clicks, from));
                doc.buffer.end_step();
            }
            Button::Middle => {
                doc.buffer.selections = vec![Selection::at(spot)];
                win.paste_selected();
                clicked = Some(Clicked::Text);
            }
            Button::Right => {
                let inside = |one: &Selection| one.range().contains(&spot);
                if !doc.buffer.selections.iter().any(inside) {
                    doc.buffer.selections = vec![Selection::at(spot)];
                }
                clicked = Some(Clicked::Menu(at.0, at.1));
            }
        }
    } else if response.held
        && let (Some((clicks, from)), Some(at)) = (doc.sight.selecting.clone(), mouse)
    {
        let part = part_at(doc, place(doc, at), clicks);
        let new = match part.start < from.start {
            true => Selection::new(from.end, part.start),
            false => Selection::new(from.start, part.end.max(from.end)),
        };
        if doc.buffer.selections != [new] && (new.anchor, new.head) != selected(doc) {
            doc.buffer.selections = vec![new];
        }
        // Past the edge, it goes on by itself.
        let past = (at.1 - area.y).min(0.0) + (at.1 - area.bottom()).max(0.0);
        if past != 0.0 {
            let to = ui.scroll_position(("text", doc.id)) + past * 0.5;
            let most = (doc.buffer.lines() as f32) * paper.height as f32 / scale - area.h * 0.4;
            ui.set_scroll(("text", doc.id), to.clamp(0.0, most.max(0.0)));
            win.wake_in(Duration::from_millis(16));
        }
    } else if !response.held && doc.sight.selecting.take().is_some() {
        // For the middle mouse button.
        let range = doc.buffer.main().range();
        if !range.is_empty() && range.len() < 1_000_000 {
            win.select_text(doc.buffer.slice(range));
        }
    }
    clicked
}

fn selected(doc: &Document) -> (usize, usize) {
    let one = doc.buffer.main();
    (one.anchor, one.head)
}

fn part_at(doc: &Document, place: usize, clicks: u32) -> Range<usize> {
    match clicks {
        2 => doc.buffer.word_at(place),
        3 => {
            let line = doc.buffer.line_of(place);
            doc.buffer.line_start(line)..(doc.buffer.line_start(line + 1)).min(doc.buffer.len())
        }
        _ => place..place,
    }
}
