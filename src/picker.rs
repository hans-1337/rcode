// SPDX-License-Identifier: GPL-3.0-only

//! The list at the top for going somewhere: to a file, a line, a function, or
//! a command. The first letter can change what is listed: ">" for commands, "@"
//! for functions and ":" for a line.

use std::{
    fs,
    path::{Path, PathBuf},
};

use rusty_ui::{
    canvas::Rect,
    lang::t,
    menu::{readable, shadow},
    theme::with_opacity,
    ui::{Align, Key, SMALL, TEXT, Ui},
    window::Win,
};

use crate::{
    app::{Rcode, long, short},
    highlight::{THEMES, own_themes},
    project,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Files,
    Commands,
    Line,
    Symbols,
    Languages,
    Colors,
    /// Folders of the disk.
    Browse {
        folders: bool,
    },
}

/// What happens when a line is chosen.
#[derive(Clone, Debug, PartialEq)]
pub enum Go {
    Nothing,
    File(PathBuf),
    Act(String),
    Line(usize),
    Language(String),
    Colors(String),
    /// Goes on in this folder.
    Into(PathBuf),
    OpenFolder(PathBuf),
}

struct Pick {
    icon: &'static str,
    label: String,
    detail: String,
    go: Go,
}

pub struct Picker {
    what: What,
    text: String,
    picks: Vec<Pick>,
    selected: usize,
    /// Where the text was before looking around.
    before: Option<(usize, f32)>,
    colors_before: String,
    follow: bool,
    new: bool,
}

const LINE: f32 = 32.0;
const MOST: usize = 300;

impl Picker {
    pub fn new(what: What, app: &Rcode) -> Self {
        let text = match what {
            What::Commands => ">".into(),
            What::Line => ":".into(),
            What::Symbols => "@".into(),
            What::Browse { .. } => {
                let document = app.documents.get(app.current);
                let near = document.and_then(|document| document.path.as_deref()?.parent());
                let folder = near.or(app.root.as_deref()).map(Path::to_path_buf);
                let folder = folder.or_else(std::env::home_dir).unwrap_or_default();
                format!("{}/", short(&folder).trim_end_matches('/'))
            }
            _ => String::new(),
        };
        let mut picker = Picker {
            what,
            text,
            picks: Vec::new(),
            selected: 0,
            before: None,
            colors_before: app.values.text("look.colors").into(),
            follow: true,
            new: true,
        };
        picker.refresh(app);
        picker
    }

    fn mode(&self) -> (What, &str) {
        let special = matches!(
            self.what,
            What::Files | What::Commands | What::Line | What::Symbols
        );
        match self.text.chars().next().filter(|_| special) {
            Some('>') => (What::Commands, &self.text[1..]),
            Some(':') => (What::Line, &self.text[1..]),
            Some('@') => (What::Symbols, &self.text[1..]),
            _ if special => (What::Files, &self.text),
            _ => (self.what, &self.text),
        }
    }

    pub fn refresh(&mut self, app: &Rcode) {
        let (what, typed) = self.mode();
        let typed = typed.trim();
        let mut start = 0;
        let picks = match what {
            What::Files => files(app, typed),
            What::Commands => commands(app, typed),
            What::Line => line(app, typed),
            What::Symbols => {
                let symbols = symbols(app, typed);
                // Starts with the function that the cursor is in.
                if typed.is_empty()
                    && let Some(document) = app.documents.get(app.current)
                {
                    let here = document.buffer.line_of(document.buffer.main().head);
                    let before = |pick: &Pick| matches!(pick.go, Go::Line(line) if line <= here);
                    start = symbols.iter().rposition(before).unwrap_or(0);
                }
                symbols
            }
            What::Languages => languages(app, typed),
            What::Colors => colors(app, typed),
            What::Browse { folders } => browse(&self.text, folders),
        };
        self.picks = picks;
        self.selected = start;
        self.follow = true;
    }

    /// Returns what was chosen, or `Go::Nothing` when it was closed.
    pub fn draw(&mut self, ui: &mut Ui, win: &mut Win, app: &mut Rcode) -> Option<Go> {
        let window = win.area;
        // A click somewhere else closes it.
        let outside = ui.touch("behind the picker", window);
        let width = (window.w - 40.0).min(620.0);
        let rows = self
            .picks
            .len()
            .min(((window.h - 140.0) / LINE).clamp(3.0, 14.0) as usize);
        let height = 52.0 + rows as f32 * LINE + if rows > 0 { 6.0 } else { 0.0 };
        let area = Rect::new(
            window.x + ((window.w - width) / 2.0).round(),
            window.y + 48.0,
            width,
            height,
        );
        shadow(ui, area);
        ui.touch("picker", area);
        if self.what == What::Colors && std::mem::take(&mut self.new) {
            let now = Go::Colors(self.colors_before.clone());
            self.selected = self
                .picks
                .iter()
                .position(|pick| pick.go == now)
                .unwrap_or(0);
        }

        let old = self.selected;
        let count = self.picks.len();
        match ui.input.key {
            Some(Key::Escape) => {
                ui.input.key = None;
                return Some(self.leave(ui, app));
            }
            Some(Key::Down) if count > 0 => self.selected = (self.selected + 1) % count,
            Some(Key::Up) if count > 0 => self.selected = (self.selected + count - 1) % count,
            Some(Key::PageDown) if count > 0 => {
                self.selected = (self.selected + rows).min(count - 1)
            }
            Some(Key::PageUp) => self.selected = self.selected.saturating_sub(rows),
            Some(Key::Enter) => {
                ui.input.key = None;
                return self.choose(self.selected, ui, app);
            }
            Some(Key::Tab) if matches!(self.what, What::Browse { .. }) => {
                ui.input.key = None;
                if let Some(Go::Into(path)) =
                    self.picks.get(self.selected).map(|pick| pick.go.clone())
                {
                    self.go_into(&path, ui, app);
                }
            }
            _ => {}
        }
        if matches!(
            ui.input.key,
            Some(Key::Down | Key::Up | Key::PageDown | Key::PageUp | Key::Tab)
        ) {
            ui.input.key = None;
            self.follow = true;
        }
        let hint = match self.what {
            What::Languages => t("Language", "Jazyk"),
            What::Colors => t("Colors", "Barvy"),
            What::Browse { .. } => t("Path", "Cesta"),
            _ => t(
                "Name of a file, > command, @ function, : line",
                "Jméno souboru, > příkaz, @ funkce, : řádek",
            ),
        };
        let field = Rect::new(area.x + 8.0, area.y + 8.0, area.w - 16.0, 36.0);
        if ui.field("picker field", field, &mut self.text, hint, false, true) {
            self.refresh(app);
        }
        if outside.hovered && ui.input.press.is_some() {
            return Some(self.leave(ui, app));
        }
        let list = Rect::new(
            area.x + 6.0,
            area.y + 50.0,
            area.w - 12.0,
            rows as f32 * LINE,
        );
        let mut top = ui.begin_scroll("picker list", list);
        let start = top;
        let mut chosen = None;
        for (index, pick) in self.picks.iter().enumerate() {
            let row = Rect::new(list.x, top, list.w, LINE);
            top += LINE;
            if row.bottom() < list.y || row.y > list.bottom() {
                continue;
            }
            let response = ui.touch(("pick", index), row);
            if index == self.selected {
                ui.fill(row, ui.radius(), with_opacity(ui.theme.accent, 0.2));
            }
            ui.highlight(row, ui.radius(), response);
            if response.left() {
                chosen = Some(index);
            }
            let icon = ui.theme.text_dim;
            ui.icon(pick.icon, (row.x + 18.0, row.middle().1), 15.0, icon);
            let style = ui.style(TEXT);
            let place = Rect::new(row.x + 36.0, row.y, row.w - 46.0, row.h);
            let taken = ui.text_width(&pick.label, style).min(place.w);
            ui.text(place, Align::Left, style, &pick.label);
            let rest = Rect::new(place.x + taken + 14.0, row.y, place.w - taken - 14.0, row.h);
            if rest.w > 30.0 {
                ui.text(rest, Align::Right, ui.dim(SMALL), &pick.detail);
            }
        }
        ui.end_scroll(top);
        let _ = start;
        if std::mem::take(&mut self.follow) {
            let line = self.selected as f32 * LINE;
            ui.scroll_to("picker list", list.h, line, line + LINE);
            ui.memory.moving = true;
        }
        if self.selected != old {
            self.look(app, ui);
        }
        chosen.and_then(|index| self.choose(index, ui, app))
    }

    /// Shows a place or colors before they are chosen.
    fn look(&mut self, app: &mut Rcode, ui: &mut Ui) {
        match self.picks.get(self.selected).map(|pick| pick.go.clone()) {
            Some(Go::Line(line)) => {
                if let Some(document) = app.documents.get_mut(app.current) {
                    let scroll = ui.scroll_position(("text", document.id));
                    self.before
                        .get_or_insert((document.buffer.main().head, scroll));
                    document.go_to(line, 0);
                }
            }
            Some(Go::Colors(name)) => app.use_colors(&name),
            _ => {}
        }
        ui.memory.again = true;
    }

    fn leave(&mut self, ui: &mut Ui, app: &mut Rcode) -> Go {
        if let (Some((place, scroll)), Some(document)) =
            (self.before, app.documents.get_mut(app.current))
        {
            document.select(crate::buffer::Selection::at(place));
            document.sight.follow = Default::default();
            ui.set_scroll(("text", document.id), scroll);
        }
        if self.what == What::Colors {
            app.use_colors(&self.colors_before);
        }
        Go::Nothing
    }

    fn go_into(&mut self, path: &Path, ui: &mut Ui, app: &Rcode) {
        self.text = format!("{}/", short(path).trim_end_matches('/'));
        ui.place_cursor(self.text.chars().count());
        ui.memory.again = true;
        self.refresh(app);
    }

    fn choose(&mut self, index: usize, ui: &mut Ui, app: &mut Rcode) -> Option<Go> {
        let go = self.picks.get(index)?.go.clone();
        match &go {
            Go::Into(path) => {
                self.go_into(path, ui, app);
                None
            }
            Go::Line(_) => {
                // Going back should lead to where it started.
                self.leave(ui, app);
                Some(go)
            }
            _ => Some(go),
        }
    }
}

fn pick(icon: &'static str, label: impl Into<String>, detail: impl Into<String>, go: Go) -> Pick {
    Pick {
        icon,
        label: label.into(),
        detail: detail.into(),
        go,
    }
}

fn name_and_folder(path: &str) -> (&str, &str) {
    path.rsplit_once('/')
        .map_or((path, ""), |(folder, name)| (name, folder))
}

fn files(app: &Rcode, typed: &str) -> Vec<Pick> {
    let root = app.root.clone().unwrap_or_default();
    let mut picks = Vec::new();
    if typed.is_empty() {
        // The other open files first.
        for (index, document) in app.documents.iter().enumerate() {
            if index != app.current
                && let Some(path) = &document.path
            {
                picks.push(pick(
                    "file",
                    document.name(),
                    t("open", "otevřený"),
                    Go::File(path.clone()),
                ));
            }
        }
    }
    for (_, path) in project::best(app.files.iter().map(String::as_str), typed, MOST) {
        let (name, folder) = name_and_folder(path);
        let go = Go::File(root.join(path));
        if !picks.iter().any(|pick| pick.go == go) {
            picks.push(pick("file", name, folder, go));
        }
    }
    if app.root.is_none() && picks.is_empty() {
        for folder in &app.state.recent {
            let name = short(folder);
            if project::fits(&name, typed).is_some() {
                picks.push(pick(
                    "folder",
                    name,
                    t("folder", "složka"),
                    Go::OpenFolder(folder.clone()),
                ));
            }
        }
    }
    picks
}

fn commands(app: &Rcode, typed: &str) -> Vec<Pick> {
    let mut all: Vec<Pick> = Vec::new();
    for (id, name, shortcut) in app.commands() {
        if id != "commands" {
            all.push(pick("play", name, readable(&shortcut), Go::Act(id)));
        }
    }
    for (extension, command) in app.extra_commands() {
        let known = &app.extensions[extension];
        let (name, keys) = (&known.command[command].name, &known.command[command].keys);
        let detail = match keys.is_empty() {
            true => known.name.clone(),
            false => readable(keys),
        };
        all.push(pick(
            "extension",
            name,
            detail,
            Go::Act(format!("extra {extension} {command}")),
        ));
    }
    sorted(all, typed)
}

/// The ones that fit, the best first.
fn sorted(all: Vec<Pick>, typed: &str) -> Vec<Pick> {
    if typed.is_empty() {
        return all;
    }
    let mut found: Vec<(i32, Pick)> = (all.into_iter())
        .filter_map(|pick| Some((project::fits(&pick.label, typed)?, pick)))
        .collect();
    found.sort_by_key(|(score, _)| -score);
    found.into_iter().map(|(_, pick)| pick).collect()
}

fn line(app: &Rcode, typed: &str) -> Vec<Pick> {
    let Some(document) = app.documents.get(app.current) else {
        return Vec::new();
    };
    let count = document.buffer.lines();
    match typed.parse::<usize>() {
        Ok(line) => {
            let line = line.clamp(1, count);
            let text: String = document.buffer.line(line - 1).chars().take(80).collect();
            let label = format!("{} {line}", t("Line", "Řádek"));
            vec![pick("right", label, text.trim(), Go::Line(line - 1))]
        }
        Err(_) => {
            let label = format!("{} 1 – {count}", t("Type a number:", "Napište číslo:"));
            vec![pick("info", label, "", Go::Nothing)]
        }
    }
}

fn symbols(app: &Rcode, typed: &str) -> Vec<Pick> {
    let Some(document) = app.documents.get(app.current) else {
        return Vec::new();
    };
    let lines = (0..document.buffer.lines()).map(|line| document.buffer.line(line).into());
    let markdown = document.language_name() == "Markdown";
    let all = project::symbols(lines, markdown).into_iter().map(|symbol| {
        let detail = match symbol.kind.as_str() {
            "#" => (symbol.line + 1).to_string(),
            kind => format!("{kind}  {}", symbol.line + 1),
        };
        pick("code", symbol.name, detail, Go::Line(symbol.line))
    });
    sorted(all.collect(), typed)
}

fn languages(app: &Rcode, typed: &str) -> Vec<Pick> {
    let mut names: Vec<String> = app
        .languages
        .all
        .iter()
        .map(|language| language.name.clone())
        .collect();
    if let Some(syntaxes) = &app.syntaxes {
        for name in syntaxes.names() {
            let known = |language: &crate::languages::Language| {
                language.name == name || language.syntax() == name
            };
            if !app.languages.all.iter().any(known) {
                names.push(name.into());
            }
        }
    }
    names.sort_by_key(|name| name.to_lowercase());
    let all = names
        .into_iter()
        .map(|name| pick("code", name.clone(), "", Go::Language(name)));
    let mut all = sorted(all.collect(), typed);
    if typed.is_empty() {
        all.insert(
            0,
            pick(
                "file",
                t("No language", "Bez jazyka"),
                "",
                Go::Language(String::new()),
            ),
        );
    }
    all
}

fn colors(app: &Rcode, typed: &str) -> Vec<Pick> {
    let mut all = vec![pick(
        "window",
        t("Like the window", "Podle okna"),
        "",
        Go::Colors("auto".into()),
    )];
    for (name, dark) in THEMES {
        let detail = if dark {
            t("dark", "tmavé")
        } else {
            t("light", "světlé")
        };
        all.push(pick("eye", name, detail, Go::Colors(name.into())));
    }
    for extension in app
        .extensions
        .iter()
        .filter(|extension| extension.is_used())
    {
        for name in own_themes(&extension.folder) {
            all.push(pick(
                "extension",
                name.clone(),
                &extension.name,
                Go::Colors(name),
            ));
        }
    }
    sorted(all, typed)
}

/// Like the tab key in a terminal: what is in the folder that was typed so far.
fn browse(text: &str, folders: bool) -> Vec<Pick> {
    let (folder, typed) = text.rsplit_once('/').unwrap_or(("~", text));
    let folder = long(if folder.is_empty() { "/" } else { folder });
    let mut picks = Vec::new();
    if folders && typed.is_empty() && folder.is_dir() {
        let name = folder
            .file_name()
            .map_or("/".into(), |name| name.to_string_lossy().into_owned());
        let label = format!("{} {name}", t("Open this folder:", "Otevřít tuto složku:"));
        picks.push(pick("check", label, "", Go::OpenFolder(folder.clone())));
    }
    let entries = fs::read_dir(&folder).into_iter().flatten().flatten();
    let mut entries: Vec<(bool, String, PathBuf)> = entries
        .map(|entry| {
            (
                !entry.path().is_dir(),
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
        .filter(|(file, name, _)| {
            !(folders && *file) && (typed.starts_with('.') || !name.starts_with('.'))
        })
        .collect();
    entries.sort_by_cached_key(|(file, name, _)| (*file, name.to_lowercase()));
    let entries = entries.into_iter().map(|(file, name, path)| match file {
        true => pick("file", name, "", Go::File(path)),
        false => pick("folder", name, "", Go::Into(path)),
    });
    let mut found = sorted(entries.collect(), typed);
    found.truncate(MOST);
    let exact = found.iter().any(|pick| pick.label == typed);
    picks.append(&mut found);
    if !folders && !typed.is_empty() && !exact {
        let label = format!("{} {typed}", t("New file:", "Nový soubor:"));
        picks.push(pick("file-new", label, "", Go::File(folder.join(typed))));
    }
    picks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsing() {
        let folder = std::env::temp_dir().join(format!("rcode-pick-{}", std::process::id()));
        fs::create_dir_all(folder.join("Deep")).unwrap();
        fs::write(folder.join("a.txt"), "").unwrap();
        fs::write(folder.join(".hidden"), "").unwrap();
        let labels = |text: &str, folders| {
            let picks = browse(&format!("{}/{text}", folder.display()), folders);
            picks.into_iter().map(|pick| pick.label).collect::<Vec<_>>()
        };
        assert_eq!(labels("", false), ["Deep", "a.txt"]);
        assert_eq!(labels("a.t", false).len(), 2);
        assert_eq!(labels("a.txt", false), ["a.txt"]);
        assert_eq!(labels("", true).len(), 2);
        assert_eq!(labels(".h", false)[0], ".hidden");
        fs::remove_dir_all(folder).unwrap();
    }
}
