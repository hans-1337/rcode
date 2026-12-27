// SPDX-License-Identifier: GPL-3.0-only

//! Draws the window: the side with the files, the tabs, the text, the panel at
//! the bottom, and what floats above them.

use std::{collections::BTreeMap, path::Path, time::Duration};

use rusty_ui::{
    canvas::Rect,
    lang::t,
    menu::{self, Chosen, Item, Menu, readable, shadow},
    theme::with_opacity,
    ui::{Align, Button, Key, Kind, SMALL, TEXT, Ui},
    window::{CursorIcon, Win},
};

use crate::{
    app::{Focus, Naming, Over, Rcode, Shell, Side, short},
    editor::{self, ADDED, CHANGED, Clicked, Extra, REMOVED, WARNING},
    extensions,
    picker::Go,
    project::{MOST_FOUND, Mark, Wanted},
};

const STRIP: f32 = 46.0;
const TABS: f32 = 38.0;
const STATUS: f32 = 26.0;
const LINE: f32 = 26.0;

/// The smallest part of the text that stays free.
const SMALLEST: f32 = 120.0;

impl Rcode {
    fn keys_of(&self, action: &str) -> String {
        readable(self.values.text(&format!("keys.{action}")))
    }

    pub fn draw_window(&mut self, ui: &mut Ui, win: &mut Win) {
        let area = win.area;
        ui.fill(area, 0.0, ui.theme.background);
        if let Some(mut settings) = self.settings.take() {
            let escape = ui.input.key == Some(Key::Escape);
            settings.draw(ui, area);
            let close = Rect::new(area.right() - 46.0, area.y + 14.0, 32.0, 32.0);
            // Escape leaves a text field first.
            let used = ui.memory.focus.is_some() || ui.memory.again;
            if ui.icon_button("close settings", close, "close") || (escape && !used) {
                ui.memory.again = true;
            } else {
                self.settings = Some(settings);
            }
            win.set_title(t("Settings of rcode", "Nastavení rcode"));
            return self.draw_over(ui, win);
        }
        if std::mem::take(&mut self.leave_field) {
            ui.memory.focus = None;
        }
        let title = self
            .documents
            .get(self.current)
            .map(|document| document.name());
        let folder = self.root.as_deref().and_then(Path::file_name);
        let folder = folder.map(|name| name.to_string_lossy().into_owned());
        let names: Vec<String> = title.into_iter().chain(folder).collect();
        win.set_title(match names.is_empty() {
            true => "rcode".into(),
            false => names.join(" – "),
        });

        let mut rest = area;
        if self.values.on("look.status") {
            rest.h -= STATUS;
            self.draw_status(ui, Rect::new(area.x, rest.bottom(), area.w, STATUS));
        }
        let strip = Rect::new(rest.x, rest.y, STRIP, rest.h);
        rest.x += STRIP;
        rest.w -= STRIP;
        self.draw_strip(ui, win, strip);
        if !self.state.side_hidden && rest.w > 420.0 {
            let most = (rest.w - 260.0).max(160.0);
            if self.state.side_width < 120.0 {
                self.state.side_width = 250.0;
            }
            let width = self.state.side_width.clamp(160.0, most).round();
            let side = Rect::new(rest.x, rest.y, width, rest.h);
            rest.x += width;
            rest.w -= width;
            self.draw_side(ui, win, side);
            let edge = Rect::new(rest.x - 3.0, rest.y, 6.0, rest.h);
            if ui.drag("side edge", edge).response.hovered || ui.touch("side edge", edge).held {
                win.set_cursor(CursorIcon::EwResize);
            }
            if ui.touch("side edge", edge).held
                && let Some((x, _)) = ui.memory.mouse
            {
                self.state.side_width = (x - side.x).clamp(160.0, most);
            }
        }
        let line = Rect::new(rest.x, rest.y, 1.0, rest.h);
        self.draw_tabs(ui, win, Rect::new(rest.x, rest.y, rest.w, TABS));
        rest.y += TABS;
        rest.h -= TABS;
        if self.panel && rest.h > SMALLEST * 1.8 {
            let most = rest.h - SMALLEST;
            if self.state.panel_height < 60.0 {
                self.state.panel_height = 240.0;
            }
            let height = self.state.panel_height.clamp(80.0, most).round();
            rest.h -= height;
            let panel = Rect::new(rest.x, rest.bottom(), rest.w, height);
            self.draw_panel(ui, win, panel);
            let edge = Rect::new(panel.x, panel.y - 3.0, panel.w, 6.0);
            let drag = ui.touch("panel edge", edge);
            if drag.hovered || drag.held {
                win.set_cursor(CursorIcon::NsResize);
            }
            if drag.held
                && let Some((_, y)) = ui.memory.mouse
            {
                self.state.panel_height = (panel.bottom() - y).clamp(80.0, most);
            }
        }
        self.draw_editor(ui, win, rest);
        ui.fill(line, 0.0, ui.theme.border);
        self.draw_picker(ui, win);
        self.draw_over(ui, win);
    }

    /// The icons on the far left.
    fn draw_strip(&mut self, ui: &mut Ui, win: &mut Win, area: Rect) {
        ui.fill(area, 0.0, ui.theme.frame);
        let sides = [
            ("folder", Side::Files, "files"),
            ("search", Side::Search, "find_files"),
            ("extension", Side::Extensions, "extensions"),
        ];
        let mut action = None;
        for (index, (icon, side, name)) in sides.into_iter().enumerate() {
            let button = Rect::new(area.x + 5.0, area.y + 6.0 + index as f32 * 42.0, 36.0, 36.0);
            let shown = self.state.side == side && !self.state.side_hidden;
            let response = ui.touch(("side", index), button);
            ui.highlight(button, ui.radius(), response);
            let color = if shown {
                ui.accent_text()
            } else {
                ui.theme.text_dim
            };
            if shown {
                let mark = Rect::new(area.x, button.y + 9.0, 3.0, 18.0);
                ui.fill(mark, 1.5, ui.theme.accent);
            }
            ui.icon(icon, button.middle(), 19.0, color);
            if response.left() {
                match shown {
                    true => self.state.side_hidden = true,
                    false => action = Some(name),
                }
            }
        }
        let bottom = Rect::new(area.x + 5.0, area.bottom() - 42.0, 36.0, 36.0);
        if ui.icon_button("settings", bottom, "settings") {
            action = Some("settings");
        }
        let terminal = Rect::new(bottom.x, bottom.y - 40.0, 36.0, 36.0);
        if ui.icon_button("panel", terminal, "terminal") {
            action = Some("panel");
        }
        if let Some(action) = action {
            self.act(action, win);
            // Clicking shows it, the keyboard stays for typing.
            if action == "files" {
                self.focus = Focus::Side;
            }
        }
    }

    fn draw_side(&mut self, ui: &mut Ui, win: &mut Win, area: Rect) {
        ui.fill(area, 0.0, ui.theme.frame);
        match self.state.side {
            Side::Files => self.draw_tree(ui, win, area),
            Side::Search => self.draw_search(ui, win, area),
            Side::Extensions => self.draw_extensions(ui, win, area),
        }
    }

    /// The title of the left side. Returns where its buttons start.
    fn side_title(ui: &mut Ui, area: Rect, text: &str, buttons: usize) -> f32 {
        let right = area.right() - 8.0 - buttons as f32 * 28.0;
        let line = Rect::new(area.x + 14.0, area.y, right - area.x - 14.0, TABS);
        ui.text(line, Align::Left, ui.bold(TEXT), text);
        right
    }

    fn draw_tree(&mut self, ui: &mut Ui, win: &mut Win, area: Rect) {
        let Some(root) = self.root.clone() else {
            Self::side_title(ui, area, t("Files", "Soubory"), 0);
            let text = t("No folder is open", "Není otevřená žádná složka");
            let high = ui.paragraph(
                area.x + 14.0,
                area.y + 50.0,
                area.w - 28.0,
                ui.dim(TEXT),
                text,
            );
            let button = Rect::new(area.x + 14.0, area.y + 62.0 + high, area.w - 28.0, 34.0);
            if ui.button(
                "open folder",
                button,
                t("Open a folder", "Otevřít složku"),
                Kind::Accent,
            ) {
                self.act("open_folder", win);
            }
            return;
        };
        let name = root
            .file_name()
            .map_or("/".into(), |name| name.to_string_lossy().into_owned());
        let right = Self::side_title(ui, area, &name, 3);
        for (index, (icon, action)) in [
            ("file-new", "tree file"),
            ("folder-new", "tree folder"),
            ("refresh", "tree refresh"),
        ]
        .into_iter()
        .enumerate()
        {
            let button = Rect::new(right + index as f32 * 28.0, area.y + 6.0, 26.0, 26.0);
            if ui.small_icon_button(("tree button", index), button, icon) {
                self.tree_act(action);
            }
        }
        let list = Rect::new(area.x, area.y + TABS, area.w, area.h - TABS);
        if std::mem::take(&mut self.tree_follow) {
            let top = self.tree_at as f32 * LINE;
            ui.scroll_to("tree", list.h, top - LINE, top + LINE * 2.0);
            ui.memory.moving = true;
        }
        let start = ui.begin_scroll("tree", list);
        let first = ((list.y - start) / LINE).max(0.0) as usize;
        let count = (list.h / LINE) as usize + 2;
        let hidden = self.values.on("files.hidden");
        let shown = self
            .documents
            .get(self.current)
            .and_then(|document| document.path.clone());
        let mut toggled = None;
        for index in first..(first + count).min(self.tree.rows.len()) {
            let line = Rect::new(
                list.x + 6.0,
                start + index as f32 * LINE,
                list.w - 12.0,
                LINE,
            );
            let row = self.tree.rows[index].clone();
            let response = ui.touch(("file", index), line);
            if shown.as_ref() == Some(&row.path) {
                ui.fill(line, ui.radius(), with_opacity(ui.theme.accent, 0.16));
            }
            ui.highlight(line, ui.radius(), response);
            if index == self.tree_at && self.focus == Focus::Side && win.focused {
                ui.ring(line.inset(0.5), ui.radius(), 1.0, ui.theme.accent);
            }
            let x = line.x + 6.0 + row.depth as f32 * 14.0;
            let middle = line.middle().1;
            let dim = ui.theme.text_dim;
            let mark = self.changed.get(&row.path).copied().or_else(|| {
                // A folder shows that something in it changed.
                let mut inside = self.changed.range(row.path.clone()..);
                let first = inside
                    .next()
                    .filter(|(path, _)| row.folder && path.starts_with(&row.path));
                first.map(|_| Mark::Changed)
            });
            if row.folder {
                let arrow = if row.open { "down" } else { "right" };
                ui.icon(arrow, (x + 5.0, middle), 11.0, dim);
                let color = ui.accent_text();
                ui.icon("folder", (x + 21.0, middle), 15.0, color);
            } else {
                let code = self.languages.of_file(&row.path, "").is_some();
                ui.icon(
                    if code { "code" } else { "file" },
                    (x + 21.0, middle),
                    14.0,
                    dim,
                );
            }
            let mut style = ui.style(TEXT);
            match mark {
                Some(Mark::Added) => style.color = ADDED,
                Some(_) => style.color = CHANGED,
                None if row.name.starts_with('.') => style.color = dim,
                None => {}
            }
            let place = Rect::new(x + 34.0, line.y, line.right() - x - 38.0, LINE);
            ui.text(place, Align::Left, style, &row.name);
            if response.left() {
                self.tree_at = index;
                self.leave_field = true;
                match row.folder {
                    true => toggled = Some(row.path.clone()),
                    false => {
                        self.jump_to(&row.path);
                    }
                }
            } else if response.middle() && !row.folder {
                self.jump_to(&row.path);
            }
            if let Some(at) = menu::wants_menu(ui, line) {
                self.tree_at = index;
                self.focus = Focus::Side;
                self.over = Some(Over::Menu(self.tree_menu(at, true)));
                ui.input.press = None;
            }
        }
        ui.end_scroll(start + self.tree.rows.len() as f32 * LINE + 20.0);
        if let Some(path) = toggled {
            self.focus = Focus::Side;
            self.tree.toggle(&path, hidden);
            ui.memory.again = true;
        }
        if let Some(at) = menu::wants_menu(ui, list) {
            self.tree_at = self.tree.rows.len();
            self.over = Some(Over::Menu(self.tree_menu(at, false)));
        }
    }

    fn jump_to(&mut self, path: &Path) {
        self.open(path);
    }

    fn tree_menu(&self, at: (f32, f32), row: bool) -> Menu<String> {
        let item = |icon, label: &str, action: &str| Item::new(icon, label, action.to_string());
        let mut items = vec![
            item("file-new", t("New file", "Nový soubor"), "tree file"),
            item("folder-new", t("New folder", "Nová složka"), "tree folder"),
        ];
        if row {
            items.push(Item::line());
            items.push(item("edit", t("Rename", "Přejmenovat"), "tree rename").keys("F2"));
            items.push(
                item(
                    "trash",
                    t("Move to the trash", "Přesunout do koše"),
                    "tree trash",
                )
                .keys("Delete"),
            );
            items.push(item(
                "folder",
                t("Show in the file manager", "Ukázat ve správci souborů"),
                "tree show",
            ));
        }
        items.push(Item::line());
        let keys = self.values.text("keys.open_folder").to_string();
        items.push(
            item(
                "folder",
                t("Open another folder", "Otevřít jinou složku"),
                "open_folder",
            )
            .keys(&keys),
        );
        Menu::new(at, items)
    }

    /// Small buttons for "Aa", whole words and patterns. True if one changed.
    fn draw_ways(ui: &mut Ui, name: &str, right: f32, middle: f32, wanted: &mut Wanted) -> bool {
        let ways = [
            ("Aa", &mut wanted.case),
            ("\"a\"", &mut wanted.word),
            (".*", &mut wanted.regex),
        ];
        let mut changed = false;
        let mut x = right - 3.0 * 28.0;
        for (label, on) in ways {
            let button = Rect::new(x, middle - 12.0, 26.0, 24.0);
            let response = ui.touch((name, label), button);
            if *on {
                ui.fill(
                    button,
                    ui.radius().min(5.0),
                    with_opacity(ui.theme.accent, 0.3),
                );
            }
            ui.highlight(button, ui.radius().min(5.0), response);
            let style = if *on { ui.style(SMALL) } else { ui.dim(SMALL) };
            ui.text(button, Align::Center, style, label);
            if response.left() {
                *on = !*on;
                changed = true;
            }
            x += 28.0;
        }
        changed
    }

    fn draw_search(&mut self, ui: &mut Ui, win: &mut Win, area: Rect) {
        Self::side_title(
            ui,
            area,
            t("Search in all files", "Hledat ve všech souborech"),
            0,
        );
        let (x, width) = (area.x + 12.0, area.w - 24.0);
        let field = Rect::new(x, area.y + TABS + 2.0, width, 32.0);
        if self.focus == Focus::Side {
            ui.focus_field("search text");
            self.focus = Focus::Editor;
        }
        let in_fields = ui.memory.focus == Some(rusty_ui::ui::id("search text"));
        // The list can be used without leaving the field.
        if in_fields {
            let count = self.search.found.len();
            let next = match (ui.input.key, self.search.selected) {
                (Some(Key::Down), None) if count > 0 => Some(0),
                (Some(Key::Down), Some(now)) => Some((now + 1).min(count.saturating_sub(1))),
                (Some(Key::Up), Some(now)) => Some(now.saturating_sub(1)),
                _ => None,
            };
            if let Some(next) = next {
                self.search.selected = Some(next);
                self.search.follow = true;
                ui.input.key = None;
            }
            if ui.input.key == Some(Key::Enter) {
                ui.input.key = None;
                match self.search.selected {
                    Some(selected) => self.show_found(selected),
                    None if count > 0 => self.show_found(0),
                    None => self.start_search(),
                }
            }
            if ui.input.key == Some(Key::Escape) {
                ui.input.key = None;
                self.back_to_text();
                ui.memory.again = true;
            }
        }
        let hint = t("Search", "Hledat");
        let mut changed = ui.field(
            "search text",
            field,
            &mut self.search.wanted.text,
            hint,
            false,
            false,
        );
        let with = Rect::new(x, field.bottom() + 6.0, width, 32.0);
        let hint = t("Replace by", "Nahradit za");
        ui.field(
            "search with",
            with,
            &mut self.search.with,
            hint,
            false,
            false,
        );
        let middle = with.bottom() + 20.0;
        changed |= Self::draw_ways(
            ui,
            "search ways",
            area.right() - 12.0,
            middle,
            &mut self.search.wanted,
        );
        if changed {
            self.start_search();
        }
        let count = self.search.found.len();
        let ready = count > 0 && self.search.running.is_none();
        if ready && !self.search.with.is_empty() {
            let button = Rect::new(x, middle - 13.0, (width - 96.0).min(130.0), 26.0);
            if ui.button(
                "replace in files",
                button,
                t("Replace all", "Nahradit vše"),
                Kind::Normal,
            ) {
                self.over = Some(Over::ReplaceAll(count));
            }
        }
        let mut top = middle + 18.0;
        let text = match (&self.search.problem, count) {
            (problem, _) if !problem.is_empty() => problem.clone(),
            (_, 0) if self.search.wanted.text.is_empty() => String::new(),
            (_, 0) if self.search.running.is_some() => t("Searching…", "Hledám…").into(),
            (_, 0) => t("Nothing found", "Nic nenalezeno").into(),
            (_, count) => {
                let more = if count > MOST_FOUND { "+" } else { "" };
                format!("{} {count}{more}", t("Found:", "Nalezeno:"))
            }
        };
        ui.text(
            Rect::new(x, top, width, 20.0),
            Align::Left,
            ui.dim(SMALL),
            &text,
        );
        top += 24.0;

        let list = Rect::new(area.x, top, area.w, area.bottom() - top);
        let mut y = ui.begin_scroll("found", list);
        let start = y;
        let mut last: Option<&Path> = None;
        let mut chosen = None;
        let root = self.root.clone().unwrap_or_default();
        let visible = |area: Rect| area.bottom() > list.y && area.y < list.bottom();
        let mut selected_at = None;
        for (index, found) in self.search.found.iter().enumerate() {
            if last != Some(&found.path) {
                last = Some(&found.path);
                let line = Rect::new(list.x + 12.0, y, list.w - 24.0, LINE);
                y += LINE;
                if visible(line) {
                    let name = found.path.file_name().unwrap_or_default().to_string_lossy();
                    let style = ui.bold(TEXT);
                    let taken = ui.text_width(&name, style).min(line.w);
                    ui.text(line, Align::Left, style, &name);
                    let folder = found
                        .path
                        .strip_prefix(&root)
                        .unwrap_or(&found.path)
                        .parent();
                    let folder = folder
                        .map(|folder| folder.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let rest =
                        Rect::new(line.x + taken + 8.0, y - LINE, line.w - taken - 8.0, LINE);
                    if rest.w > 20.0 {
                        ui.text(rest, Align::Left, ui.dim(SMALL), &folder);
                    }
                }
            }
            let line = Rect::new(list.x + 6.0, y, list.w - 12.0, LINE - 2.0);
            y += LINE - 2.0;
            if self.search.selected == Some(index) {
                selected_at = Some(line.y - start);
            }
            if !visible(line) {
                continue;
            }
            let response = ui.touch(("found", index), line);
            if self.search.selected == Some(index) {
                ui.fill(line, ui.radius(), with_opacity(ui.theme.accent, 0.2));
            }
            ui.highlight(line, ui.radius(), response);
            let space = found
                .text
                .chars()
                .take_while(|char| char.is_whitespace())
                .count();
            let number = format!("{}", found.line + 1);
            let left = Rect::new(line.x + 4.0, line.y, 34.0, line.h);
            ui.text(left, Align::Right, ui.dim(SMALL), &number);
            let place = Rect::new(line.x + 46.0, line.y, line.w - 50.0, line.h);
            // What was found is a bit to the right, not outside of the line.
            let skip = space.max(found.from.saturating_sub(24)).min(found.from);
            let skip = if found.from >= 120 {
                space.min(20)
            } else {
                skip
            };
            let text: String = found.text.chars().skip(skip).take(160).collect();
            if found.from < 120 {
                let part = |from: usize, to: usize| {
                    found
                        .text
                        .chars()
                        .skip(from)
                        .take(to - from)
                        .collect::<String>()
                };
                let style = ui.style(TEXT);
                let from = place.x + ui.text_width(&part(skip, found.from), style);
                let wide = ui.text_width(&part(found.from, found.to), style);
                let mark = Rect::new(
                    from,
                    line.y + 4.0,
                    wide.min(place.right() - from).max(0.0),
                    line.h - 8.0,
                );
                ui.fill(mark, 2.0, with_opacity(WARNING, 0.35));
            }
            ui.text(place, Align::Left, ui.style(TEXT), &text);
            if response.left() {
                chosen = Some(index);
            }
        }
        ui.end_scroll(y + 20.0);
        if std::mem::take(&mut self.search.follow)
            && let Some(top) = selected_at
        {
            ui.scroll_to("found", list.h, top - LINE, top + LINE * 2.0);
            ui.memory.moving = true;
        }
        if let Some(index) = chosen {
            self.show_found(index);
            ui.memory.focus = None;
        }
        let _ = win;
    }

    fn draw_extensions(&mut self, ui: &mut Ui, _win: &mut Win, area: Rect) {
        let right = Self::side_title(ui, area, t("Extensions", "Rozšíření"), 2);
        let folder = Rect::new(right, area.y + 6.0, 26.0, 26.0);
        if ui.small_icon_button("extensions folder", folder, "folder") {
            let _ = std::fs::create_dir_all(extensions::folder());
            let _ = std::process::Command::new("xdg-open")
                .arg(extensions::folder())
                .spawn();
        }
        let refresh = Rect::new(right + 28.0, area.y + 6.0, 26.0, 26.0);
        if ui.small_icon_button("extensions refresh", refresh, "refresh") {
            self.reload_extensions();
        }
        let (x, width) = (area.x + 12.0, area.w - 24.0);
        let list = Rect::new(area.x, area.y + TABS, area.w, area.h - TABS);
        let mut y = ui.begin_scroll("extensions", list) + 4.0;
        let buttons = [
            ("code", t("Add a language", "Přidat jazyk"), "language"),
            (
                "extension",
                t("Make an extension", "Vytvořit rozšíření"),
                "example",
            ),
            (
                "download",
                t("Install from an address", "Nainstalovat z adresy"),
                "install",
            ),
        ];
        for (icon, label, what) in buttons {
            let button = Rect::new(x, y, width, 32.0);
            let response = ui.touch(("make", what), button);
            ui.fill(button, ui.radius(), ui.theme.control);
            ui.highlight(button, ui.radius(), response);
            let color = ui.accent_text();
            ui.icon(icon, (button.x + 18.0, button.middle().1), 15.0, color);
            let text = Rect::new(button.x + 36.0, button.y, width - 44.0, 32.0);
            ui.text(text, Align::Left, ui.style(TEXT), label);
            y += 38.0;
            if response.left() {
                match what {
                    "language" => self.over = Some(Over::Language(Box::default(), String::new())),
                    "example" => match extensions::new_example() {
                        Ok(file) => {
                            self.reload_extensions();
                            self.open(&file);
                        }
                        Err(err) => self.over = Some(Over::Problem(err.to_string())),
                    },
                    _ => {
                        self.over = Some(Over::Name {
                            title: t("Address of the git repository", "Adresa repozitáře git"),
                            text: "https://".into(),
                            what: Naming::Install,
                        })
                    }
                }
            }
        }
        if self.installing {
            let text = t("Installing…", "Instaluji…");
            ui.text(
                Rect::new(x, y, width, 24.0),
                Align::Left,
                ui.dim(TEXT),
                text,
            );
            y += 28.0;
        }
        y += 8.0;
        let mut opened = None;
        let mut switched = None;
        for (index, extension) in self.extensions.iter_mut().enumerate() {
            let about = match extension.problem.is_empty() {
                true => extension.description.clone(),
                false => extension.problem.clone(),
            };
            let lines = ui.lines(&about, ui.dim(SMALL), width - 20.0, 5);
            let height = 58.0 + lines.len() as f32 * 17.0;
            let card = Rect::new(x, y, width, height);
            let response = ui.touch(("extension", index), card);
            ui.fill(card, ui.radius(), ui.theme.card);
            ui.highlight(card, ui.radius(), response);
            ui.outline(card, ui.radius(), ui.theme.border);
            let name = Rect::new(card.x + 10.0, card.y + 6.0, width - 66.0, 24.0);
            ui.text(name, Align::Left, ui.bold(TEXT), &extension.name);
            let mut on = !extension.off;
            if ui.switch(
                ("extension on", index),
                card.right() - 10.0,
                name.middle().1,
                &mut on,
            ) {
                switched = Some(extension.switch(on));
            }
            let mut bottom = card.y + 32.0;
            for line in &lines {
                let mut style = ui.dim(SMALL);
                if !extension.problem.is_empty() {
                    style.color = REMOVED;
                }
                ui.text(
                    Rect::new(card.x + 10.0, bottom, width - 20.0, 17.0),
                    Align::Left,
                    style,
                    line,
                );
                bottom += 17.0;
            }
            let summary = extension.summary();
            ui.text(
                Rect::new(card.x + 10.0, bottom, width - 20.0, 20.0),
                Align::Left,
                ui.dim(SMALL),
                &summary,
            );
            y += height + 8.0;
            if response.left() {
                opened = Some(extension.folder.join("extension.toml"));
            }
        }
        ui.end_scroll(y + 10.0);
        match switched {
            Some(Err(err)) => self.over = Some(Over::Problem(err.to_string())),
            Some(Ok(())) => self.use_extensions(),
            None => {
                if let Some(file) = opened {
                    self.open(&file);
                }
            }
        }
    }

    fn draw_tabs(&mut self, ui: &mut Ui, win: &mut Win, area: Rect) {
        ui.fill(area, 0.0, ui.theme.frame);
        let edge = Rect::new(area.x, area.bottom() - 1.0, area.w, 1.0);
        ui.fill(edge, 0.0, ui.theme.border);
        // The buttons on the right.
        let running = self.is_running();
        let buttons = match running {
            true => vec![("stop", "stop")],
            false => vec![("hammer", "build"), ("play", "run")],
        };
        let mut right = area.right() - 6.0;
        for (icon, action) in buttons {
            right -= 32.0;
            let button = Rect::new(right, area.y + 4.0, 30.0, 30.0);
            let response = ui.touch(("task", action), button);
            ui.highlight(button, ui.radius(), response);
            let color = match action {
                "run" => ADDED,
                "stop" => REMOVED,
                _ => ui.theme.text,
            };
            ui.icon(icon, button.middle(), 17.0, color);
            if response.left() {
                self.act(action, win);
            }
        }
        let bar = Rect::new(area.x, area.y, right - 6.0 - area.x, area.h);
        let count = self.documents.len();
        if count == 0 {
            return;
        }
        let names = self.tab_names();
        let style = ui.style(TEXT);
        let widths: Vec<f32> = names
            .iter()
            .map(|name| (ui.text_width(name, style) + 58.0).clamp(90.0, 240.0))
            .collect();
        let all: f32 = widths.iter().sum();
        let left: f32 = widths[..self.current.min(count)].iter().sum();
        // Always so that the open one can be seen.
        let mut offset = ui.memory_number("tabs offset");
        if ui.memory.mouse.is_some_and(|mouse| bar.contains(mouse)) {
            offset += std::mem::take(&mut ui.input.scroll);
        }
        if ui.memory_number("tab shown") != self.current as f32 {
            ui.remember_number("tab shown", self.current as f32);
            offset = offset.min(left).max(left + widths[self.current] - bar.w);
        }
        let offset = offset.clamp(0.0, (all - bar.w).max(0.0));
        ui.remember_number("tabs offset", offset);
        ui.begin_clip(bar);
        let mut x = bar.x - offset;
        let mut close = None;
        let mut show = None;
        let mut moved = None;
        for (index, name) in names.iter().enumerate() {
            let document = &self.documents[index];
            let mut tab = Rect::new(x, bar.y, widths[index], bar.h);
            x += widths[index];
            let drag = ui.drag(("tab", document.id), tab);
            let response = drag.response;
            if let Some((by, _)) = drag.moved {
                tab.x += by;
                if drag.dropped {
                    moved = Some((index, tab.middle().0));
                }
            }
            let current = index == self.current;
            if current {
                ui.fill(tab, 0.0, self.style.background);
                let mark = Rect::new(tab.x, tab.y, tab.w, 2.0);
                ui.fill(mark, 0.0, ui.theme.accent);
            } else {
                ui.highlight(tab, 0.0, response);
            }
            let style = if current {
                ui.style(TEXT)
            } else {
                ui.dim(TEXT)
            };
            let text = Rect::new(tab.x + 16.0, tab.y, tab.w - 48.0, tab.h);
            ui.text(text, Align::Left, style, name);
            ui.fill(
                Rect::new(tab.right() - 1.0, tab.y + 9.0, 1.0, tab.h - 18.0),
                0.0,
                ui.theme.border,
            );
            let button = Rect::new(tab.right() - 30.0, tab.y + 8.0, 22.0, 22.0);
            let over = ui.memory.mouse.is_some_and(|mouse| tab.contains(mouse));
            let changed = document.buffer.is_changed();
            if changed && !over {
                let (x, y) = button.middle();
                ui.fill(
                    Rect::new(x - 4.0, y - 4.0, 8.0, 8.0),
                    4.0,
                    ui.theme.text_dim,
                );
            } else if (over || current)
                && ui.small_icon_button(("close tab", document.id), button, "close")
            {
                close = Some(index);
            }
            if ui.input.press == Some(Button::Left) && response.hovered {
                show = Some(index);
            }
            if response.middle() {
                close = Some(index);
            }
        }
        ui.end_clip();
        if let Some(index) = show {
            self.show(index);
            ui.memory.focus = None;
        }
        if let Some((from, at)) = moved {
            let mut x = bar.x - offset;
            let mut to = 0;
            for width in &widths {
                if at < x + width || to == count - 1 {
                    break;
                }
                x += width;
                to += 1;
            }
            let document = self.documents.remove(from);
            self.documents.insert(to, document);
            self.current = to;
        }
        if let Some(index) = close {
            self.close(index);
            ui.memory.again = true;
        }
    }

    /// Two files with the same name also show their folder.
    fn tab_names(&self) -> Vec<String> {
        let names: Vec<String> = self
            .documents
            .iter()
            .map(|document| document.name())
            .collect();
        let more = |(index, name): (usize, &String)| {
            let same = names.iter().filter(|other| *other == name).count() > 1;
            let path = self.documents[index].path.as_deref();
            let folder = path.and_then(|path| path.parent()?.file_name());
            match folder.filter(|_| same) {
                Some(folder) => format!("{name} – {}", folder.to_string_lossy()),
                None => name.clone(),
            }
        };
        names.iter().enumerate().map(more).collect()
    }

    fn draw_editor(&mut self, ui: &mut Ui, win: &mut Win, mut area: Rect) {
        if self.documents.is_empty() {
            return self.draw_welcome(ui, win, area);
        }
        self.update_find();
        if self.find.as_ref().is_some_and(|find| find.shown) {
            let bar = self.draw_find(ui, win, area);
            area.y += bar;
            area.h -= bar;
        }
        let Some(document) = self.documents.get_mut(self.current) else {
            return;
        };
        if let Some(line) = document.buffer.take_changed() {
            document.highlight.changed(line);
            // The marks move with the lines, until git is asked again.
        }
        let largest = self.values.number("performance.largest") * 1_000_000.0;
        let small = document.buffer.text().len_bytes() as f32 <= largest;
        if let (Some(syntaxes), Some(language), true) = (&self.syntaxes, &document.language, small)
        {
            let first = document.sight.first;
            let last = first + document.sight.fits + 2;
            let done = document.highlight.update(
                &document.buffer,
                syntaxes,
                language,
                &self.colors,
                (first, last),
            );
            ui.memory.moving |= !done;
        }
        let mut problems = BTreeMap::new();
        for problem in &self.problems {
            if document.path.as_ref() == Some(&problem.path) {
                *problems.entry(problem.line).or_insert(false) |= problem.error;
            }
        }
        let found = self.find.as_ref().filter(|find| find.shown);
        let marks = std::mem::take(&mut document.marks);
        let quiet = self.over.is_none() && self.picker.is_none();
        let focused =
            win.focused && self.focus == Focus::Editor && quiet && ui.memory.focus.is_none();
        let extra = Extra {
            found: found.map_or(&[], |find| &find.found),
            problems: &problems,
            marks: &marks,
            focused,
            cursor_on: !self.blink_off,
        };
        let before = document.sight.first;
        let clicked = editor::draw(ui, win, document, area, &self.style, &mut self.fonts, extra);
        document.marks = marks;
        // It scrolled, so other lines need their colors.
        if document.sight.first != before {
            ui.memory.again = true;
        }
        if clicked.is_some() {
            self.focus = Focus::Editor;
            self.suggest = None;
            ui.memory.again = true;
            document.sight.typed = Some(std::time::Instant::now());
            self.blink_off = false;
        }
        match clicked {
            Some(Clicked::Menu(x, y)) => self.over = Some(Over::Menu(self.text_menu((x, y)))),
            Some(Clicked::Definition) => self.go_to_definition(),
            _ => {}
        }
        if focused && self.blinks() {
            win.wake_in(Duration::from_millis(530));
        } else if self.blink_off {
            self.blink_off = false;
            ui.memory.again = true;
        }
        self.draw_suggestions(ui, area);
    }

    fn text_menu(&self, at: (f32, f32)) -> Menu<String> {
        let item = |icon, label: &str, action: &str| {
            let keys = self.values.text(&format!("keys.{action}")).to_string();
            Item::new(icon, label, action.to_string()).keys(&keys)
        };
        Menu::new(
            at,
            vec![
                item("cut", t("Cut", "Vyjmout"), "cut"),
                item("copy", t("Copy", "Kopírovat"), "copy"),
                item("paste", t("Paste", "Vložit"), "paste"),
                Item::line(),
                item(
                    "right",
                    t("Go to where it is made", "Přejít na místo vzniku"),
                    "definition",
                ),
                item(
                    "search",
                    t("Find in all files", "Najít ve všech souborech"),
                    "find_files",
                ),
                item(
                    "code",
                    t("Comment on or off", "Zakomentovat a zpět"),
                    "comment",
                ),
                Item::line(),
                item("play", t("Run", "Spustit"), "run"),
                item("list", t("All commands", "Všechny příkazy"), "commands"),
            ],
        )
    }

    fn draw_suggestions(&mut self, ui: &mut Ui, area: Rect) {
        let Some(suggest) = &self.suggest else {
            return;
        };
        let Some(document) = self.documents.get(self.current) else {
            return;
        };
        let place = editor::cursor_place(ui, document, area, &self.style, &self.fonts);
        let rows = suggest.all.len().min(8);
        let height = rows as f32 * LINE + 8.0;
        let below = place.bottom() + height + 4.0 < area.bottom();
        let y = if below {
            place.bottom() + 2.0
        } else {
            place.y - height - 2.0
        };
        let x = (place.x - 30.0).clamp(area.x, (area.right() - 330.0).max(area.x));
        let list = Rect::new(x, y, 320.0, height);
        shadow(ui, list);
        ui.touch("suggestions", list);
        let first = (suggest.selected + 1).saturating_sub(rows);
        let mut used = None;
        for (line, index) in (first..first + rows).enumerate() {
            let (word, help, snippet) = &suggest.all[index];
            let row = Rect::new(
                list.x + 4.0,
                list.y + 4.0 + line as f32 * LINE,
                list.w - 8.0,
                LINE,
            );
            let response = ui.touch(("suggestion", line), row);
            if index == suggest.selected {
                ui.fill(
                    row,
                    ui.radius().min(6.0),
                    with_opacity(ui.theme.accent, 0.22),
                );
            }
            ui.highlight(row, ui.radius().min(6.0), response);
            let icon = if *snippet { "bolt" } else { "edit" };
            let dim = ui.theme.text_dim;
            ui.icon(icon, (row.x + 13.0, row.middle().1), 12.0, dim);
            let text = Rect::new(row.x + 26.0, row.y, row.w - 32.0, row.h);
            ui.text(text, Align::Left, ui.style(TEXT), word);
            if !help.is_empty() {
                let taken = ui.text_width(word, ui.style(TEXT)) + 12.0;
                let rest = Rect::new(text.x + taken, text.y, (text.w - taken).max(0.0), text.h);
                ui.text(rest, Align::Right, ui.dim(SMALL), help);
            }
            if response.left() {
                used = Some(index);
            }
        }
        if let Some(index) = used {
            self.use_suggestion(index);
            ui.memory.again = true;
        }
    }

    /// Returns how high it is.
    fn draw_find(&mut self, ui: &mut Ui, win: &mut Win, area: Rect) -> f32 {
        let Some(mut find) = self.find.take() else {
            return 0.0;
        };
        let height = if find.replaces { 80.0 } else { 44.0 };
        let bar = Rect::new(area.x, area.y, area.w, height);
        ui.fill(bar, 0.0, ui.theme.card);
        ui.fill(
            Rect::new(bar.x, bar.bottom() - 1.0, bar.w, 1.0),
            0.0,
            ui.theme.border,
        );
        ui.touch("find bar", bar);
        if std::mem::take(&mut find.enter) {
            ui.focus_field("find text");
        }
        let in_field = |ui: &Ui, name: &str| ui.memory.focus == Some(rusty_ui::ui::id(name));
        let (in_find, in_with) = (in_field(ui, "find text"), in_field(ui, "find with"));
        let mut step = None;
        let mut action = "";
        if in_find || in_with {
            match ui.input.key {
                Some(Key::Escape) => {
                    find.shown = false;
                    ui.memory.focus = None;
                    self.focus = Focus::Editor;
                    ui.memory.again = true;
                }
                Some(Key::Enter) if ui.input.alt => action = "select",
                Some(Key::Enter) if in_with && ui.input.ctrl => action = "all",
                Some(Key::Enter) if in_with => action = "one",
                Some(Key::Enter) => step = Some(ui.input.shift),
                Some(Key::Down) => step = Some(false),
                Some(Key::Up) => step = Some(true),
                _ => {}
            }
            if matches!(
                ui.input.key,
                Some(Key::Escape | Key::Enter | Key::Down | Key::Up)
            ) {
                ui.input.key = None;
            }
        }
        let width = (bar.w - 330.0).clamp(120.0, 420.0);
        let field = Rect::new(bar.x + 10.0, bar.y + 6.0, width, 32.0);
        let hint = t("Find", "Najít");
        ui.field(
            "find text",
            field,
            &mut find.wanted.text,
            hint,
            false,
            false,
        );
        let middle = field.middle().1;
        Self::draw_ways(
            ui,
            "find ways",
            field.right() + 92.0,
            middle,
            &mut find.wanted,
        );
        let count = find.found.len();
        let text = match count {
            _ if !find.problem.is_empty() => find.problem.clone(),
            0 if find.wanted.text.is_empty() => String::new(),
            0 => t("Nothing found", "Nic nenalezeno").into(),
            _ => format!("{} / {count}", find.current + 1),
        };
        let rest = Rect::new(
            field.right() + 100.0,
            field.y,
            bar.right() - field.right() - 210.0,
            32.0,
        );
        ui.text(rest, Align::Left, ui.dim(SMALL), &text);
        for (index, icon) in ["up", "down", "close"].into_iter().enumerate() {
            let button = Rect::new(
                bar.right() - 104.0 + index as f32 * 32.0,
                middle - 14.0,
                28.0,
                28.0,
            );
            if ui.small_icon_button(("find button", index), button, icon) {
                match index {
                    2 => {
                        find.shown = false;
                        ui.memory.focus = None;
                    }
                    index => step = Some(index == 0),
                }
            }
        }
        if find.replaces {
            let field = Rect::new(field.x, field.bottom() + 4.0, width, 32.0);
            let hint = t("Replace by", "Nahradit za");
            ui.field("find with", field, &mut find.with, hint, false, false);
            let one = Rect::new(field.right() + 8.0, field.y, 90.0, 32.0);
            if ui.button("replace one", one, t("Replace", "Nahradit"), Kind::Normal) {
                action = "one";
            }
            let all = Rect::new(one.right() + 8.0, field.y, 110.0, 32.0);
            if ui.button(
                "replace all",
                all,
                t("Replace all", "Nahradit vše"),
                Kind::Normal,
            ) {
                action = "all";
            }
        }
        let shown = find.shown;
        self.find = Some(find);
        match action {
            "one" => self.replace_one(),
            "all" => self.replace_all(),
            "select" => self.select_found(),
            _ => {}
        }
        if let Some(back) = step {
            self.find_step(back);
        }
        self.update_find();
        let _ = win;
        if shown { height } else { 0.0 }
    }

    /// Without any file.
    fn draw_welcome(&mut self, ui: &mut Ui, win: &mut Win, area: Rect) {
        ui.fill(area, 0.0, self.style.background);
        let width = (area.w - 60.0).min(440.0);
        let x = (area.x + (area.w - width) / 2.0).round();
        let mut lines = vec![
            ("quick_open", t("Go to a file", "Přejít na soubor")),
            ("commands", t("All commands", "Všechny příkazy")),
            ("open_folder", t("Open a folder", "Otevřít složku")),
            ("open", t("Open a file", "Otevřít soubor")),
            ("new", t("New file", "Nový soubor")),
            (
                "find_files",
                t("Find in all files", "Najít ve všech souborech"),
            ),
            ("new_terminal", t("New terminal", "Nový terminál")),
        ];
        if self.root.is_none() {
            lines.retain(|(action, _)| !["quick_open", "find_files"].contains(action));
        }
        let recent: Vec<_> = (self.state.recent.iter())
            .filter(|folder| Some(*folder) != self.root.as_ref())
            .take(5)
            .cloned()
            .collect();
        let more = if recent.is_empty() {
            0.0
        } else {
            44.0 + recent.len() as f32 * 32.0
        };
        let height = 60.0 + lines.len() as f32 * 34.0 + more;
        let mut y = (area.y + ((area.h - height) * 0.4).max(10.0)).round();
        ui.text(
            Rect::new(x, y, width, 40.0),
            Align::Left,
            ui.bold(24.0),
            "rcode",
        );
        y += 56.0;
        for (action, label) in lines {
            let row = Rect::new(x - 10.0, y, width + 20.0, 32.0);
            let response = ui.touch(("welcome", action), row);
            ui.highlight(row, ui.radius(), response);
            let text = Rect::new(x, y, width, 32.0);
            ui.text(text, Align::Left, ui.style(TEXT), label);
            ui.text(text, Align::Right, ui.dim(SMALL), &self.keys_of(action));
            if response.left() {
                self.act(action, win);
            }
            y += 34.0;
        }
        if recent.is_empty() {
            return;
        }
        let title = Rect::new(x, y + 16.0, width, 24.0);
        ui.text(
            title,
            Align::Left,
            ui.dim(SMALL),
            t("Last folders", "Poslední složky"),
        );
        y += 44.0;
        let mut opened = None;
        for (index, folder) in recent.into_iter().enumerate() {
            let row = Rect::new(x - 10.0, y, width + 20.0, 30.0);
            if row.bottom() > area.bottom() {
                break;
            }
            let response = ui.touch(("recent", index), row);
            ui.highlight(row, ui.radius(), response);
            let name = folder
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let text = Rect::new(x, y, width, 30.0);
            let style = ui.style(TEXT);
            let taken = ui.text_width(&name, style) + 16.0;
            ui.text(text, Align::Left, style, &name);
            let rest = Rect::new(x + taken, y, (width - taken).max(0.0), 30.0);
            ui.text(rest, Align::Right, ui.dim(SMALL), &short(&folder));
            if response.left() {
                opened = Some(folder);
            }
            y += 32.0;
        }
        if let Some(folder) = opened {
            self.open_folder(folder);
        }
    }

    fn draw_panel(&mut self, ui: &mut Ui, win: &mut Win, area: Rect) {
        ui.fill(area, 0.0, self.style.background);
        ui.fill(Rect::new(area.x, area.y, area.w, 1.0), 0.0, ui.theme.border);
        let bar = Rect::new(area.x, area.y + 1.0, area.w, 34.0);
        let mut x = bar.x + 8.0;
        let count = self.problems.len();
        let label = match count {
            0 => t("Problems", "Problémy").to_string(),
            _ => format!("{} {count}", t("Problems", "Problémy")),
        };
        // A tab with an optional cross. Returns whether it was chosen or closed.
        let mut tab = |ui: &mut Ui,
                       name: usize,
                       label: &str,
                       shown: bool,
                       icon: Option<(&'static str, [u8; 4])>,
                       closes: bool| {
            let style = if shown { ui.style(TEXT) } else { ui.dim(TEXT) };
            let before = if icon.is_some() { 20.0 } else { 0.0 };
            let wide = (ui.text_width(label, style) + before).min(240.0)
                + if closes { 42.0 } else { 20.0 };
            let area = Rect::new(x, bar.y + 3.0, wide, bar.h - 6.0);
            x += wide + 4.0;
            let response = ui.touch(("panel tab", name), area);
            if shown {
                ui.fill(area, ui.radius().min(6.0), ui.theme.control);
            }
            ui.highlight(area, ui.radius().min(6.0), response);
            if let Some((icon, color)) = icon {
                ui.icon(icon, (area.x + 17.0, area.middle().1), 12.0, color);
            }
            let rest = if closes { 30.0 } else { 8.0 };
            let text = Rect::new(
                area.x + 10.0 + before,
                area.y,
                area.w - 10.0 - before - rest,
                area.h,
            );
            ui.text(text, Align::Left, style, label);
            let cross = Rect::new(area.right() - 24.0, area.y + 4.0, 20.0, 20.0);
            let closed = closes && ui.small_icon_button(("close panel tab", name), cross, "close");
            (response.left(), closed || (closes && response.middle()))
        };
        let shown = self.shell.is_none();
        if tab(ui, 0, &label, shown, None, false).0 {
            self.shell = None;
        }
        let mut close = None;
        let mut show = None;
        for shell in &self.shells {
            let icon = shell
                .task
                .as_ref()
                .map(|task| match (task.took, task.failed) {
                    (None, _) => ("play", ADDED),
                    (Some(_), true) => ("close", REMOVED),
                    (Some(_), false) => ("check", ADDED),
                });
            let icon = icon.or(Some(("terminal", ui.theme.text_dim)));
            let name = match shell.terminal.running() {
                Some(program) if shell.task.is_none() => program,
                _ => shell.name.clone(),
            };
            let (chosen, closed) = tab(
                ui,
                shell.id,
                &name,
                self.shell == Some(shell.id),
                icon,
                true,
            );
            if chosen {
                show = Some(shell.id);
            }
            if closed {
                close = Some(shell.id);
            }
        }
        let plus = Rect::new(x + 2.0, bar.y + 4.0, 26.0, 26.0);
        if ui.small_icon_button("new terminal", plus, "plus") {
            self.new_terminal();
        }
        let hide = Rect::new(bar.right() - 34.0, bar.y + 4.0, 26.0, 26.0);
        if ui.small_icon_button("hide panel", hide, "close") {
            self.act("panel", win);
        }
        if let Some(id) = show {
            self.shell = Some(id);
            self.focus = Focus::Panel;
            self.leave_field = true;
        }
        if let Some(id) = close {
            self.close_shell(id);
            ui.memory.again = true;
        }

        let content = Rect::new(area.x, bar.bottom(), area.w, area.bottom() - bar.bottom());
        let quiet = self.over.is_none() && self.picker.is_none() && ui.memory.focus.is_none();
        let focused = win.focused && self.focus == Focus::Panel && quiet;
        if content.contains(ui.memory.mouse.unwrap_or((-1.0, -1.0)))
            && ui.input.press.is_some()
            && quiet
        {
            self.focus = Focus::Panel;
            self.leave_field = true;
            ui.memory.again = true;
        }
        if self.shell.is_none() {
            return self.draw_problems(ui, content);
        }
        let mut opened = None;
        if let Some(Shell { id, terminal, .. }) = self.shell() {
            // Two clicks on a place in a file go there.
            if ui.input.clicks == 2 && ui.input.press == Some(Button::Left) {
                opened = terminal.selected_text();
            }
            terminal.draw(ui, win, *id, content, focused);
        }
        let _ = opened;
    }

    fn draw_problems(&mut self, ui: &mut Ui, area: Rect) {
        if self.problems.is_empty() {
            let text = t(
                "No problems. Build with F7 to look for some.",
                "Žádné problémy. Sestavením pomocí F7 se nějaké najdou.",
            );
            let line = Rect::new(area.x + 16.0, area.y + 8.0, area.w - 32.0, 24.0);
            return ui.text(line, Align::Left, ui.dim(TEXT), text);
        }
        let mut y = ui.begin_scroll("problems", area) + 2.0;
        let mut chosen = None;
        let root = self.root.clone().unwrap_or_default();
        for (index, problem) in self.problems.iter().enumerate() {
            let row = Rect::new(area.x + 8.0, y, area.w - 16.0, LINE);
            y += LINE;
            if row.bottom() < area.y || row.y > area.bottom() {
                continue;
            }
            let response = ui.touch(("problem", index), row);
            if self.problem == Some(index) {
                ui.fill(row, ui.radius(), with_opacity(ui.theme.accent, 0.2));
            }
            ui.highlight(row, ui.radius(), response);
            let color = if problem.error { REMOVED } else { WARNING };
            let (icon, middle) = (if problem.error { "close" } else { "info" }, row.middle().1);
            ui.icon(icon, (row.x + 14.0, middle), 13.0, color);
            let path = problem.path.strip_prefix(&root).unwrap_or(&problem.path);
            let place = format!("{}:{}", path.to_string_lossy(), problem.line + 1);
            let wide = ui.text_width(&place, ui.dim(SMALL)).min(row.w * 0.4);
            let right = Rect::new(row.right() - wide - 8.0, row.y, wide, row.h);
            ui.text(right, Align::Right, ui.dim(SMALL), &place);
            let text = Rect::new(row.x + 30.0, row.y, right.x - row.x - 42.0, row.h);
            ui.text(text, Align::Left, ui.style(TEXT), &problem.text);
            if response.left() {
                chosen = Some(index);
            }
        }
        ui.end_scroll(y + 6.0);
        if let Some(index) = chosen {
            self.show_problem(index);
        }
    }

    fn draw_status(&mut self, ui: &mut Ui, area: Rect) {
        ui.fill(area, 0.0, ui.theme.frame);
        ui.fill(Rect::new(area.x, area.y, area.w, 1.0), 0.0, ui.theme.border);
        let style = ui.dim(SMALL);
        // From the right: these can be clicked.
        let mut right = area.right() - 8.0;
        let mut part = |ui: &mut Ui, name: &'static str, text: &str| {
            let width = ui.text_width(text, style) + 16.0;
            right -= width;
            let place = Rect::new(right, area.y + 2.0, width, area.h - 3.0);
            let response = ui.touch(("status", name), place);
            ui.highlight(place, 4.0, response);
            ui.text(place, Align::Center, style, text);
            response.left()
        };
        let mut action = None;
        if let Some(document) = self.documents.get_mut(self.current) {
            let language = match document.language_name() {
                "" => t("Text", "Text").to_string(),
                name => name.to_string(),
            };
            if part(ui, "language", &language) {
                action = Some("language");
            }
            let ends = if document.buffer.crlf { "CRLF" } else { "LF" };
            if part(ui, "ends", ends) {
                document.buffer.crlf = !document.buffer.crlf;
            }
            let indent = document.buffer.indent;
            let kind = if indent.tabs {
                t("Tabs", "Tabulátory")
            } else {
                t("Spaces", "Mezery")
            };
            if part(ui, "indent", &format!("{kind}: {}", indent.width)) {
                // Goes through the usual ones.
                let usual = [(false, 2), (false, 4), (false, 8), (true, 4), (true, 8)];
                let now = usual
                    .iter()
                    .position(|one| *one == (indent.tabs, indent.width));
                let (tabs, width) = usual[now.map_or(0, |now| (now + 1) % usual.len())];
                document.buffer.indent = crate::buffer::Indent { tabs, width };
            }
            let main = document.buffer.main();
            let (line, column) = document.buffer.position(main.head);
            let mut place = format!(
                "{} {}, {} {}",
                t("Line", "Řádek"),
                line + 1,
                t("column", "sloupec"),
                column + 1
            );
            let count = main.range().len();
            if document.buffer.selections.len() > 1 {
                place = format!(
                    "{} {}",
                    document.buffer.selections.len(),
                    t("cursors", "kurzorů")
                );
            } else if count > 0 {
                place += &format!(" ({count})");
            }
            if part(ui, "place", &place) {
                action = Some("line");
            }
        }
        let mut x = area.x + 10.0;
        if let Some(branch) = &self.branch {
            let color = ui.theme.text_dim;
            ui.icon("split-right", (x + 6.0, area.middle().1), 11.0, color);
            let changed = if self.changed.is_empty() { "" } else { "*" };
            let text = format!("{branch}{changed}");
            let width = ui.text_width(&text, style).min(220.0);
            ui.text(
                Rect::new(x + 17.0, area.y, width + 2.0, area.h),
                Align::Left,
                style,
                &text,
            );
            x += width + 32.0;
        }
        let errors = self.problems.iter().filter(|problem| problem.error).count();
        let others = self.problems.len() - errors;
        if !self.problems.is_empty() {
            let place = Rect::new(x - 4.0, area.y + 2.0, 74.0, area.h - 3.0);
            let response = ui.touch(("status", "problems"), place);
            ui.highlight(place, 4.0, response);
            ui.icon("close", (x + 6.0, area.middle().1), 11.0, REMOVED);
            ui.text(
                Rect::new(x + 15.0, area.y, 20.0, area.h),
                Align::Left,
                style,
                &errors.to_string(),
            );
            ui.icon("info", (x + 42.0, area.middle().1), 11.0, WARNING);
            ui.text(
                Rect::new(x + 51.0, area.y, 20.0, area.h),
                Align::Left,
                style,
                &others.to_string(),
            );
            if response.left() {
                action = Some("problems");
            }
            x += 84.0;
        }
        if let Some((text, _)) = &self.message {
            let place = Rect::new(x, area.y, right - x - 10.0, area.h);
            if place.w > 40.0 {
                ui.text(place, Align::Left, ui.style(SMALL), text);
            }
        }
        match action {
            Some("language") => self.pick(crate::picker::What::Languages),
            Some("line") => self.pick(crate::picker::What::Line),
            Some(_) => {
                self.shell = None;
                self.panel = true;
            }
            None => {}
        }
    }

    fn draw_picker(&mut self, ui: &mut Ui, win: &mut Win) {
        let Some(mut picker) = self.picker.take() else {
            return;
        };
        match picker.draw(ui, win, self) {
            None => self.picker = Some(picker),
            Some(go) => {
                ui.memory.focus = None;
                ui.memory.again = true;
                if go != Go::Nothing {
                    self.focus = Focus::Editor;
                }
                self.go(go, win);
            }
        }
    }

    fn draw_over(&mut self, ui: &mut Ui, win: &mut Win) {
        let Some(over) = self.over.take() else {
            return;
        };
        let area = win.area;
        // `None` as the next one closes it.
        let next = match over {
            Over::Menu(mut menu) => match menu.draw(ui, area) {
                Chosen::Open => Some(Over::Menu(menu)),
                Chosen::Closed => None,
                Chosen::Action(action) => {
                    match action.starts_with("tree ") {
                        true => self.tree_act(&action),
                        false => self.act(&action, win),
                    }
                    self.over.take()
                }
            },
            Over::Unsaved(ids, then) => {
                let names: Vec<String> = (self.documents.iter())
                    .filter(|document| ids.contains(&document.id))
                    .map(|document| document.name())
                    .collect();
                let title = t("Save the changes?", "Uložit změny?");
                let buttons = [
                    t("Save", "Uložit"),
                    t("Don't save", "Neukládat"),
                    t("Cancel", "Zrušit"),
                ];
                match menu::question(ui, area, title, &names.join(", "), &buttons, false) {
                    None => Some(Over::Unsaved(ids, then)),
                    Some(2) => None,
                    Some(answer) => {
                        self.answer_unsaved(answer == 0, ids, then, win);
                        self.over.take()
                    }
                }
            }
            Over::Newer(id) => {
                let document = self.documents.iter().find(|document| document.id == id);
                let name = document.map(|document| document.name()).unwrap_or_default();
                let text = t(
                    "Another program changed this file, and you have changes that aren't saved.",
                    "Tento soubor změnil jiný program a vy v něm máte neuložené změny.",
                );
                let buttons = [
                    t("Keep mine", "Nechat moje"),
                    t("Load the other", "Načíst druhé"),
                ];
                match menu::question(ui, area, &name, text, &buttons, false) {
                    None => Some(Over::Newer(id)),
                    Some(answer) => {
                        self.answer_newer(id, answer == 1);
                        None
                    }
                }
            }
            Over::Name {
                title,
                mut text,
                what,
            } => {
                let button = match what {
                    Naming::Install => t("Install", "Nainstalovat"),
                    Naming::Rename(_) => t("Rename", "Přejmenovat"),
                    Naming::SaveAs(_) => t("Save", "Uložit"),
                    _ => t("Create", "Vytvořit"),
                };
                match menu::ask_text(ui, area, title, &mut text, button, t("Cancel", "Zrušit")) {
                    None => Some(Over::Name { title, text, what }),
                    Some(answer) => {
                        if let Some(text) = answer {
                            self.name(text, what);
                        }
                        self.over.take()
                    }
                }
            }
            Over::Trash(path) => {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let title = t("Move to the trash?", "Přesunout do koše?");
                let buttons = [t("Move", "Přesunout"), t("Cancel", "Zrušit")];
                match menu::question(ui, area, title, &name, &buttons, true) {
                    None => Some(Over::Trash(path)),
                    Some(answer) => {
                        if answer == 0 {
                            self.trash(&path);
                        }
                        self.over.take()
                    }
                }
            }
            Over::ReplaceAll(count) => {
                let title = t("Replace in all files?", "Nahradit ve všech souborech?");
                let text = format!(
                    "„{}“ → „{}“: {count}. {}",
                    self.search.wanted.text,
                    self.search.with,
                    t(
                        "Files that aren't open are saved right away.",
                        "Soubory, které nejsou otevřené, se hned uloží.",
                    )
                );
                let buttons = [t("Replace", "Nahradit"), t("Cancel", "Zrušit")];
                match menu::question(ui, area, title, &text, &buttons, false) {
                    None => Some(Over::ReplaceAll(count)),
                    Some(answer) => {
                        if answer == 0 {
                            self.replace_in_files();
                        }
                        self.over.take()
                    }
                }
            }
            Over::Language(mut new, mut problem) => {
                match draw_language(ui, area, &mut new, &problem) {
                    None => Some(Over::Language(new, problem)),
                    Some(false) => None,
                    Some(true) => match extensions::new_language(&new) {
                        Ok(file) => {
                            self.reload_extensions();
                            self.open(&file);
                            let text = t(
                                "The language is ready. More about it can be set in this file.",
                                "Jazyk je připravený. Víc se dá nastavit v tomto souboru.",
                            );
                            self.say(text);
                            None
                        }
                        Err(err) => {
                            problem = err.to_string();
                            Some(Over::Language(new, problem))
                        }
                    },
                }
            }
            Over::Problem(text) => {
                let title = "rcode";
                match menu::question(ui, area, title, &text, &[t("Close", "Zavřít")], false) {
                    None => Some(Over::Problem(text)),
                    Some(_) => None,
                }
            }
        };
        if next.is_none() {
            ui.memory.focus = None;
            ui.memory.again = true;
        }
        self.over = next;
    }
}

/// The form for a new language. True means that it should be made.
fn draw_language(
    ui: &mut Ui,
    area: Rect,
    new: &mut extensions::NewLanguage,
    problem: &str,
) -> Option<bool> {
    let title = t("Add a language", "Přidat jazyk");
    let text = match problem.is_empty() {
        true => t(
            "Only the name and the endings are needed, the rest can wait.",
            "Potřeba je jen jméno a přípony, zbytek může počkat.",
        ),
        false => problem,
    };
    let place = menu::dialog(ui, area, title, text, 5.0 * 56.0 + 50.0);
    let fields: [(&str, &str, &mut String); 5] = [
        (t("Name", "Jméno"), "Brainfuck", &mut new.name),
        (
            t("Endings of its files", "Přípony souborů"),
            "bf, b",
            &mut new.files,
        ),
        (
            t("A comment starts with", "Komentář začíná"),
            "#",
            &mut new.comment,
        ),
        (
            t("Keywords", "Klíčová slova"),
            "if then else while",
            &mut new.keywords,
        ),
        (
            t("Command that runs a file", "Příkaz, který soubor spustí"),
            "bf {file}",
            &mut new.run,
        ),
    ];
    let mut answer = match ui.input.key {
        Some(Key::Escape) => Some(false),
        Some(Key::Enter) => Some(true),
        _ => None,
    };
    if answer.is_some() {
        ui.input.key = None;
    }
    let mut y = place.bottom() - 5.0 * 56.0 - 40.0;
    for (index, (label, hint, text)) in fields.into_iter().enumerate() {
        ui.text(
            Rect::new(place.x, y, place.w, 18.0),
            Align::Left,
            ui.dim(SMALL),
            label,
        );
        let field = Rect::new(place.x, y + 19.0, place.w, 30.0);
        ui.field(("language", index), field, text, hint, false, index == 0);
        y += 56.0;
    }
    let mut right = place.right();
    for (index, label) in [t("Add", "Přidat"), t("Cancel", "Zrušit")]
        .into_iter()
        .enumerate()
        .rev()
    {
        let width = ui.text_width(label, ui.style(TEXT)) + 36.0;
        right -= width;
        let button = Rect::new(right, place.bottom() - 34.0, width, 34.0);
        let kind = if index == 0 {
            Kind::Accent
        } else {
            Kind::Normal
        };
        if ui.button(("language button", index), button, label, kind) {
            answer = Some(index == 0);
        }
        right -= 10.0;
    }
    answer
}
