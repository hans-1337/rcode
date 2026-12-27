// SPDX-License-Identifier: GPL-3.0-only

//! What the window does. `view.rs` draws it.

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    env, fs,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use regex::Regex;
use rusty_ui::{
    app_settings::{AppSettings, ConfigFile, Kind, Values},
    canvas::Fonts,
    files,
    lang::t,
    look::Look,
    menu::Menu,
    settings::SettingsPage,
    terminal::{self, Faces, Happened, Palette, Terminal},
    theme::{Theme, with_opacity},
    ui::{Key, Ui},
    window::{KeyPress, Pasted, Program, Waker, Win},
};
use serde::{Deserialize, Serialize};

use crate::{
    buffer::{Indent, Move, Selection},
    document::Document,
    editor::{Follow, Style},
    extensions::{self, Extension, Input, NewLanguage, Output},
    highlight::{self, Syntaxes},
    languages::{Language, Languages},
    picker::{Go, Picker, What},
    project::{self, Found, Mark, Stop, Tree, Wanted},
    tasks::{self, Problem, Step},
};

/// Where the keyboard is, if it isn't in a text field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Editor,
    Side,
    Panel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    #[default]
    Files,
    Search,
    Extensions,
}

/// What other threads found out.
pub enum Message {
    Syntaxes(Arc<Syntaxes>, Vec<String>),
    Files(Vec<String>),
    Found(usize, Vec<Found>),
    Searched(usize),
    /// Of one file.
    Marks(usize, BTreeMap<usize, Mark>),
    Changed(BTreeMap<PathBuf, Mark>),
    /// A command of an extension ended.
    Filtered(Filtered),
    Installed(Result<PathBuf>),
}

pub struct Filtered {
    document: usize,
    version: u64,
    range: Range<usize>,
    output: Output,
    result: Result<String>,
}

#[derive(Default)]
pub struct Search {
    pub wanted: Wanted,
    pub with: String,
    pub found: Vec<Found>,
    pub problem: String,
    /// The line with the keyboard.
    pub selected: Option<usize>,
    pub follow: bool,
    pub running: Option<Stop>,
    pub number: usize,
}

/// The bar for searching in a file.
#[derive(Default)]
pub struct Find {
    pub wanted: Wanted,
    pub with: String,
    pub replaces: bool,
    pub found: Vec<Range<usize>>,
    pub current: usize,
    pub problem: String,
    /// What it was searched for: which file, its version, and the text.
    known: Option<(usize, u64, Wanted)>,
    /// Put the cursor into the field.
    pub enter: bool,
    pub shown: bool,
}

/// Words to finish what is being typed.
pub struct Suggest {
    /// The word, more about it, and whether it is a snippet.
    pub all: Vec<(String, String, bool)>,
    pub selected: usize,
}

pub struct Shell {
    pub id: usize,
    pub terminal: Terminal,
    pub name: String,
    pub task: Option<Running>,
}

/// Something that was started with a button.
pub struct Running {
    pub step: Step,
    pub folder: PathBuf,
    pub started: Instant,
    pub took: Option<Duration>,
    pub failed: bool,
    looked: Instant,
}

pub enum Over {
    Menu(Menu<String>),
    /// Unsaved files. What happens afterwards.
    Unsaved(Vec<usize>, Then),
    /// This one changed on the disk.
    Newer(usize),
    Name {
        title: &'static str,
        text: String,
        what: Naming,
    },
    Trash(PathBuf),
    ReplaceAll(usize),
    Language(Box<NewLanguage>, String),
    Problem(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    Close,
    Quit,
    Folder(PathBuf),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Naming {
    SaveAs(usize),
    File(PathBuf),
    Folder(PathBuf),
    Rename(PathBuf),
    Install,
}

/// What stays when the window closes.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub side: Side,
    pub side_hidden: bool,
    pub side_width: f32,
    pub panel_height: f32,
    pub recent: Vec<PathBuf>,
    /// The open files of every folder, with line and column.
    files: HashMap<String, Vec<(PathBuf, usize, usize)>>,
}

pub struct Rcode {
    pub description: AppSettings,
    pub values: Values,
    pub settings: Option<SettingsPage>,
    pub state: State,

    pub documents: Vec<Document>,
    pub current: usize,
    next_id: usize,
    closed: Vec<(PathBuf, usize)>,
    /// Where the cursor was, for going back.
    trail: Vec<(PathBuf, usize)>,
    trail_at: usize,

    pub root: Option<PathBuf>,
    pub tree: Tree,
    pub tree_at: usize,
    pub tree_follow: bool,
    pub branch: Option<String>,
    pub changed: BTreeMap<PathBuf, Mark>,
    pub files: Vec<String>,

    pub search: Search,
    pub find: Option<Find>,
    pub suggest: Option<Suggest>,
    pub picker: Option<Picker>,
    pub over: Option<Over>,
    pub focus: Focus,
    /// A text field is in use.
    pub typing: bool,
    /// Take the keyboard away from text fields.
    pub leave_field: bool,

    pub panel: bool,
    pub shells: Vec<Shell>,
    /// Which one is shown. `None` are the problems.
    pub shell: Option<usize>,
    next_shell: usize,
    pub problems: Vec<Problem>,
    pub problem: Option<usize>,

    pub extensions: Vec<Extension>,
    pub languages: Languages,
    pub syntaxes: Option<Arc<Syntaxes>>,
    pub colors: Arc<syntect::highlighting::Theme>,
    pub style: Style,
    pub fonts: Fonts,
    font: String,
    shell_style: terminal::Style,
    pub blink_off: bool,
    pub larger: f32,
    pub message: Option<(String, Instant)>,
    pub installing: bool,
    messages: Receiver<Message>,
    pub sender: Sender<Message>,
    pub waker: Waker,
    /// The next key press isn't also a letter.
    quitting: bool,
}

fn state_file() -> PathBuf {
    files::state_home().join("rcode/state.toml")
}

/// These work in the terminal, too. Everything else goes to the program there.
const IN_TERMINAL: [&str; 24] = [
    "panel",
    "terminal",
    "new_terminal",
    "problems",
    "build",
    "run",
    "test",
    "stop",
    "next_problem",
    "previous_problem",
    "commands",
    "files",
    "find_files",
    "extensions",
    "next_tab",
    "previous_tab",
    "fullscreen",
    "settings",
    "new_window",
    "open_folder",
    "save_all",
    "larger",
    "smaller",
    "reopen",
];

/// These belong to a text field while one is in use.
const IN_FIELD: [&str; 17] = [
    "undo",
    "redo",
    "cut",
    "copy",
    "paste",
    "select_all",
    "complete",
    "comment",
    "line_up",
    "line_down",
    "delete_line",
    "line_below",
    "line_above",
    "indent",
    "outdent",
    "select_more",
    "next_same",
];

impl Rcode {
    pub fn new(
        description: AppSettings,
        paths: Vec<(PathBuf, usize, usize)>,
        settings: bool,
        new: bool,
        win: &mut Win,
    ) -> Result<Self> {
        let values = Values::read(&description);
        let state = fs::read_to_string(state_file()).unwrap_or_default();
        let state: State = toml::from_str(&state).unwrap_or_default();
        let (sender, messages) = channel();
        let font = values.text("look.mono_font").to_string();
        let faces = Faces::new(&font)?;
        let look = values.look();
        let colors = Arc::new(highlight::theme("", look.dark, &[]));
        let style = editor_style(&values, &colors, 0.0);
        let mut app = Rcode {
            settings: settings.then(|| SettingsPage::new(description.clone())),
            state,
            documents: Vec::new(),
            current: 0,
            next_id: 1,
            closed: Vec::new(),
            trail: Vec::new(),
            trail_at: 0,
            root: None,
            tree: Tree::default(),
            tree_at: 0,
            tree_follow: false,
            branch: None,
            changed: BTreeMap::new(),
            files: Vec::new(),
            search: Search::default(),
            find: None,
            suggest: None,
            picker: None,
            over: None,
            focus: Focus::Editor,
            typing: false,
            leave_field: false,
            panel: false,
            shells: Vec::new(),
            shell: None,
            next_shell: 1,
            problems: Vec::new(),
            problem: None,
            extensions: extensions::load(),
            languages: Languages::new(),
            syntaxes: None,
            shell_style: shell_style(&values, faces, &style, 0.0),
            colors,
            style,
            fonts: Fonts::new(&font)?,
            font,
            blink_off: false,
            larger: 0.0,
            message: None,
            installing: false,
            messages,
            sender,
            waker: win.waker(),
            quitting: false,
            values,
            description,
        };
        app.use_extensions();
        app.use_settings();
        let restore = paths.is_empty() && !new && app.values.on("files.restore");
        let last = app.state.recent.first().filter(|_| restore).cloned();
        for (path, line, column) in paths {
            if path.is_dir() {
                app.open_folder(path);
                continue;
            }
            if app.root.is_none()
                && let Some(folder) = path.parent()
                && let Some((_, root)) = app.languages.project_of(folder)
            {
                app.open_root(root);
            }
            app.open(&path);
            if line > 0
                && let Some(document) = app.document()
            {
                document.go_to(line - 1, column.saturating_sub(1));
            }
        }
        if let Some(last) = last.filter(|last| last.is_dir()) {
            app.open_folder(last);
        }
        Ok(app)
    }

    /// Runs something in another thread, which wakes the window up afterwards.
    fn in_background(&self, work: impl FnOnce(&Sender<Message>) + Send + 'static) {
        let (sender, waker) = (self.sender.clone(), self.waker.clone());
        thread::spawn(move || {
            work(&sender);
            waker.wake();
        });
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), Instant::now()));
    }

    fn fail(&mut self, text: impl std::fmt::Display) {
        self.over = Some(Over::Problem(text.to_string()));
    }

    // Settings and extensions

    fn use_settings(&mut self) {
        let look = self.values.look();
        rusty_ui::lang::set_czech(look.czech);
        let font = self.values.text("look.mono_font").to_string();
        let mut faces = self.shell_style.faces.clone();
        if font != self.font
            && let (Ok(fonts), Ok(new)) = (Fonts::new(&font), Faces::new(&font))
        {
            self.fonts = fonts;
            self.font = font;
            faces = new;
        }
        self.use_colors(&self.values.text("look.colors").to_string());
        self.shell_style = shell_style(&self.values, faces, &self.style, self.larger);
        for shell in &mut self.shells {
            let history = self.values.number("performance.history") as usize;
            shell.terminal.set_style(self.shell_style.clone(), history);
        }
    }

    /// Also for a look at colors before choosing them.
    pub fn use_colors(&mut self, name: &str) {
        let used = self
            .extensions
            .iter()
            .filter(|extension| extension.is_used());
        let folders: Vec<PathBuf> = used.map(|extension| extension.folder.clone()).collect();
        let dark = self.values.look().dark;
        self.colors = Arc::new(highlight::theme(name, dark, &folders));
        self.style = editor_style(&self.values, &self.colors, self.larger);
        for document in &mut self.documents {
            document.highlight.clear();
        }
    }

    pub fn use_extensions(&mut self) {
        self.languages = extensions::languages(&self.extensions);
        let used = self
            .extensions
            .iter()
            .filter(|extension| extension.is_used());
        let own = used.flat_map(Extension::syntaxes).collect();
        self.in_background(move |sender| {
            let (syntaxes, problems) = Syntaxes::new(own);
            let _ = sender.send(Message::Syntaxes(Arc::new(syntaxes), problems));
        });
        for index in 0..self.documents.len() {
            self.find_language(index);
        }
    }

    pub fn reload_extensions(&mut self) {
        self.extensions = extensions::load();
        self.use_extensions();
        let broken = self
            .extensions
            .iter()
            .find(|extension| !extension.problem.is_empty());
        if let Some(extension) = broken {
            let text = format!("{}: {}", extension.name, extension.problem);
            self.say(text.lines().next().unwrap_or("").to_string());
        }
    }

    fn find_language(&mut self, index: usize) {
        let document = &mut self.documents[index];
        let Some(path) = document.path.clone() else {
            return;
        };
        let line = document.first_line();
        let known = self.languages.of_file(&path, &line).cloned();
        let by_color = || self.syntaxes.as_ref()?.of_file(&path, &line);
        let new = known.or_else(by_color);
        if new != document.language {
            document.language = new;
            document.highlight.clear();
        }
    }

    pub fn set_language(&mut self, name: &str) {
        let known = self.languages.by_name(name).cloned();
        let language = known.unwrap_or_else(|| Language {
            name: name.into(),
            ..Default::default()
        });
        if let Some(document) = self.document() {
            document.language = Some(language).filter(|language| !language.name.is_empty());
            document.highlight.clear();
        }
    }

    fn usual_indent(&self) -> Indent {
        Indent {
            tabs: self.values.text("edit.indent") == "tabs",
            width: (self.values.number("edit.width") as usize).clamp(1, 16),
        }
    }

    pub fn set(&mut self, key: &str, value: toml::Value) {
        let mut file = ConfigFile::open(&self.description);
        file.set(key, value);
        self.values = Values::read(&self.description);
        self.use_settings();
    }

    // Files

    pub fn document(&mut self) -> Option<&mut Document> {
        self.documents.get_mut(self.current)
    }

    fn by_id(&self, id: usize) -> Option<usize> {
        self.documents.iter().position(|document| document.id == id)
    }

    fn new_id(&mut self) -> usize {
        self.next_id += 1;
        self.next_id - 1
    }

    pub fn show(&mut self, index: usize) {
        if index < self.documents.len() {
            self.current = index;
            self.suggest = None;
            self.focus = Focus::Editor;
            self.leave_field = true;
            self.follow_tree();
        }
    }

    /// Marks the open file on the left.
    fn follow_tree(&mut self) {
        let hidden = self.values.on("files.hidden");
        let path = self
            .documents
            .get(self.current)
            .and_then(|document| document.path.clone());
        if let Some(path) = path
            && let Some(index) = self.tree.show(&path, hidden)
        {
            self.tree_at = index;
            self.tree_follow = true;
        }
    }

    /// Opens a file, or shows it if it is open.
    pub fn open(&mut self, path: &Path) -> bool {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.into());
        let is = |document: &Document| document.path.as_deref() == Some(&path);
        if let Some(index) = self.documents.iter().position(is) {
            self.show(index);
            return true;
        }
        let id = self.new_id();
        let usual = self.usual_indent();
        let document = match path.exists() {
            true => Document::read(id, &path, usual),
            // It is made when it is saved.
            false => {
                let mut document = Document::empty(id, usual);
                document.path = Some(path.clone());
                Ok(document)
            }
        };
        match document {
            Ok(document) => {
                let locked = document.locked.clone();
                self.add(document);
                self.look_at_git(self.current);
                if let Some(why) = locked {
                    self.say(why);
                }
                true
            }
            Err(err) => {
                self.fail(format!("{}: {err}", path.display()));
                false
            }
        }
    }

    fn add(&mut self, document: Document) {
        // An empty new file isn't needed anymore.
        let unused = |document: &Document| {
            document.path.is_none() && document.buffer.len() == 0 && !document.buffer.is_changed()
        };
        if self.documents.get(self.current).is_some_and(unused) {
            self.documents.remove(self.current);
            self.current = self.current.saturating_sub(1);
        }
        let index = (self.current + 1).min(self.documents.len());
        self.documents.insert(index, document);
        self.find_language(index);
        let usual = self.usual_indent();
        let document = &mut self.documents[index];
        if let Some(language) = &document.language {
            // Only a file that doesn't show it itself follows the language.
            let found = document.buffer.indent;
            if found == usual {
                document.buffer.indent = language.indent(usual);
            }
        }
        self.show(index);
    }

    pub fn new_file(&mut self) {
        let id = self.new_id();
        let document = Document::empty(id, self.usual_indent());
        self.add(document);
    }

    /// Runs the formatters and writes the file. False if it has no name yet or
    /// it didn't work.
    pub fn save(&mut self, index: usize) -> bool {
        let Some(document) = self.documents.get(index) else {
            return true;
        };
        if document.path.is_none() {
            self.current = index;
            self.ask_save_as();
            return false;
        }
        if document.locked.is_some() {
            return true;
        }
        // Markdown needs two spaces at the end of a line for a line break.
        let trim = self.values.on("save.trim") && document.language_name() != "Markdown";
        let last_line = self.values.on("save.last_line");
        self.format(index);
        let document = &mut self.documents[index];
        document.buffer.clean(trim, last_line);
        if let Err(err) = document.save() {
            let text = format!("{}: {err}", document.name());
            self.fail(text);
            return false;
        }
        let path = document.path.clone().unwrap_or_default();
        self.find_language(index);
        self.look_at_git(index);
        self.read_changed();
        if path.starts_with(extensions::folder()) {
            self.reload_extensions();
        }
        if path == ConfigFile::open(&self.description).path() {
            self.values = Values::read(&self.description);
            self.use_settings();
        }
        true
    }

    /// Commands of extensions that change a file before it is saved.
    fn format(&mut self, index: usize) {
        if !self.values.on("extensions.on_save") {
            return;
        }
        let language = self.documents[index].language_name().to_string();
        let used = self
            .extensions
            .iter()
            .filter(|extension| extension.is_used());
        let commands: Vec<String> = used
            .flat_map(|extension| &extension.command)
            .filter(|command| command.on_save && command.fits(&language))
            .map(|command| command.run.clone())
            .collect();
        let wait = Duration::from_secs_f32(self.values.number("extensions.wait").max(0.5));
        for command in commands {
            let document = &mut self.documents[index];
            let Some(path) = document.path.clone() else {
                return;
            };
            let folder = path.parent().unwrap_or(Path::new("/")).to_path_buf();
            let text = document.buffer.text().to_string();
            let (sender, receiver) = channel();
            let line = tasks::fill(&command, &path);
            let input = text.clone();
            thread::spawn(move || sender.send(extensions::filter(&line, &input, &folder)));
            match receiver.recv_timeout(wait) {
                Ok(Ok(new)) if !new.trim().is_empty() || text.trim().is_empty() => {
                    if new != text {
                        document.buffer.set_text(&new);
                    }
                }
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    let text = format!("{command}: {err}");
                    self.say(text.lines().next().unwrap_or("").to_string());
                }
                Err(_) => {
                    let late = t("took too long", "trvá příliš dlouho");
                    self.say(format!("{command}: {late}"));
                }
            }
        }
    }

    pub fn save_all(&mut self) -> bool {
        let changed = |document: &Document| document.buffer.is_changed() && document.path.is_some();
        (0..self.documents.len()).all(|index| !changed(&self.documents[index]) || self.save(index))
    }

    fn ask_save_as(&mut self) {
        let Some(document) = self.documents.get(self.current) else {
            return;
        };
        let folder = self.root.clone().or_else(env::home_dir).unwrap_or_default();
        let path = document.path.clone().unwrap_or_else(|| folder.join(""));
        self.over = Some(Over::Name {
            title: t("Save as", "Uložit jako"),
            text: short(&path),
            what: Naming::SaveAs(document.id),
        });
    }

    /// Closes a file, or asks if it isn't saved.
    pub fn close(&mut self, index: usize) {
        let Some(document) = self.documents.get(index) else {
            return;
        };
        if document.buffer.is_changed() {
            self.show(index);
            let id = self.documents[index].id;
            self.over = Some(Over::Unsaved(vec![id], Then::Close));
            return;
        }
        self.drop_document(index);
    }

    fn drop_document(&mut self, index: usize) {
        let document = self.documents.remove(index);
        if let Some(path) = document.path {
            let line = document.buffer.position(document.buffer.main().head).0;
            self.closed.push((path, line));
        }
        if self.current > index || self.current >= self.documents.len() {
            self.current = self.current.saturating_sub(1);
        }
        self.suggest = None;
    }

    fn unsaved(&self) -> Vec<usize> {
        let documents = self.documents.iter();
        let unsaved = documents.filter(|document| document.buffer.is_changed());
        unsaved.map(|document| document.id).collect()
    }

    /// The answer to the question about unsaved files.
    pub fn answer_unsaved(&mut self, save: bool, ids: Vec<usize>, then: Then, win: &mut Win) {
        for id in &ids {
            let Some(index) = self.by_id(*id) else {
                continue;
            };
            if save && !self.save(index) {
                return;
            }
            if then == Then::Close {
                self.drop_document(index);
            }
        }
        match then {
            Then::Close => {}
            Then::Quit => self.quit(win),
            Then::Folder(folder) => {
                // They were not wanted.
                self.documents
                    .retain(|document| !ids.contains(&document.id));
                self.open_folder(folder);
            }
        }
    }

    fn quit(&mut self, win: &mut Win) {
        self.quitting = true;
        self.keep_state();
        win.close();
    }

    /// Another program changed files, or the window was away for a while.
    pub fn look_at_disk(&mut self) {
        let hidden = self.values.on("files.hidden");
        if self.root.is_some() {
            self.tree.read(hidden);
            self.tree_at = self.tree_at.min(self.tree.rows.len().saturating_sub(1));
        }
        for index in 0..self.documents.len() {
            let document = &mut self.documents[index];
            if !document.is_old() {
                continue;
            }
            if document.buffer.is_changed() {
                self.over.get_or_insert(Over::Newer(document.id));
            } else if document.reload().is_ok() {
                self.look_at_git(index);
            }
        }
        self.read_changed();
    }

    pub fn answer_newer(&mut self, id: usize, load: bool) {
        if let Some(index) = self.by_id(id) {
            let document = &mut self.documents[index];
            match load {
                true => drop(document.reload()),
                false => document.keep(),
            }
        }
    }

    // The folder

    /// Closes the files of the old folder and opens those that were open in the
    /// new one.
    pub fn open_folder(&mut self, folder: PathBuf) {
        let unsaved = self.unsaved();
        if !unsaved.is_empty() {
            self.over = Some(Over::Unsaved(unsaved, Then::Folder(folder)));
            return;
        }
        self.keep_state();
        self.documents.clear();
        self.current = 0;
        self.open_root(folder);
        let root = self.root.clone().unwrap_or_default();
        let files = self.state.files.get(&*root.to_string_lossy()).cloned();
        for (path, line, column) in files.unwrap_or_default() {
            if path.is_file()
                && self.open(&path)
                && let Some(document) = self.document()
            {
                document.go_to(line, column);
            }
        }
        self.over = None;
        if !self.documents.is_empty() {
            self.show(0);
        } else {
            self.focus = Focus::Side;
            self.state.side = Side::Files;
        }
    }

    fn open_root(&mut self, folder: PathBuf) {
        let folder = std::path::absolute(&folder).unwrap_or(folder);
        self.tree = Tree::new(folder.clone(), self.values.on("files.hidden"));
        self.tree_at = 0;
        self.state.recent.retain(|other| *other != folder);
        self.state.recent.insert(0, folder.clone());
        self.state.recent.truncate(12);
        self.root = Some(folder);
        self.search = Search::default();
        self.problems.clear();
        self.files.clear();
        self.changed.clear();
        self.read_changed();
    }

    fn read_changed(&mut self) {
        let Some(root) = self.root.clone() else {
            return;
        };
        self.branch = project::branch(&root);
        if self.branch.is_some() {
            self.in_background(move |sender| {
                let _ = sender.send(Message::Changed(project::changed_files(&root)));
            });
        }
    }

    fn look_at_git(&self, index: usize) {
        let document = &self.documents[index];
        let (id, path) = (document.id, document.path.clone());
        if let Some(path) = path.filter(|path| project::branch(path).is_some()) {
            self.in_background(move |sender| {
                let _ = sender.send(Message::Marks(id, project::marks(&path)));
            });
        }
    }

    pub fn read_files(&self) {
        if let Some(root) = self.root.clone() {
            let hidden = self.values.on("files.hidden");
            self.in_background(move |sender| {
                let _ = sender.send(Message::Files(project::all_files(&root, hidden)));
            });
        }
    }

    pub fn keep_state(&mut self) {
        if let Some(root) = &self.root {
            let files = self.documents.iter().filter_map(|document| {
                let path = document.path.clone()?;
                let (line, column) = document.buffer.position(document.buffer.main().head);
                Some((path, line, column))
            });
            let files = files.collect();
            self.state
                .files
                .insert(root.to_string_lossy().into(), files);
        }
        let recent = &self.state.recent;
        self.state
            .files
            .retain(|folder, _| recent.iter().any(|other| other == Path::new(folder)));
        let text = toml::to_string(&self.state).map_err(anyhow::Error::from);
        let saved = text.and_then(|text| Ok(files::write(&state_file(), &text)?));
        if let Err(err) = saved {
            eprintln!("rcode: {err}");
        }
    }

    /// The folder for new files: the one with the keyboard, or that of the file.
    pub fn chosen_folder(&self) -> PathBuf {
        let row = self.tree.rows.get(self.tree_at);
        let folder = row.map(|row| match row.folder {
            true => row.path.clone(),
            false => row.path.parent().unwrap_or(Path::new("/")).into(),
        });
        folder
            .or_else(|| self.root.clone())
            .or_else(env::home_dir)
            .unwrap_or_default()
    }

    /// Somebody typed a name.
    pub fn name(&mut self, text: String, what: Naming) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let done: Result<()> = (|| {
            match what {
                Naming::SaveAs(id) => {
                    let path = long(&text);
                    if path.is_dir() {
                        anyhow::bail!(t("This is a folder", "Toto je složka"));
                    }
                    if let Some(folder) = path.parent() {
                        fs::create_dir_all(folder)?;
                    }
                    if let Some(index) = self.by_id(id) {
                        let old = self.documents[index].path.replace(path.clone());
                        let exists = path.exists() && old.as_ref() != Some(&path);
                        if exists {
                            self.documents[index].path = old;
                            anyhow::bail!(t(
                                "There is a file with this name already",
                                "Soubor s tímto jménem už existuje",
                            ));
                        }
                        self.save(index);
                        self.look_at_disk();
                        self.follow_tree();
                    }
                }
                Naming::File(folder) => {
                    let path = folder.join(&text);
                    if let Some(folder) = path.parent() {
                        fs::create_dir_all(folder)?;
                    }
                    fs::File::create_new(&path)?;
                    self.tree.read(self.values.on("files.hidden"));
                    self.open(&path);
                }
                Naming::Folder(folder) => {
                    let path = folder.join(&text);
                    fs::create_dir_all(&path)?;
                    self.tree_at = self
                        .tree
                        .show(&path, self.values.on("files.hidden"))
                        .unwrap_or(0);
                    self.look_at_disk();
                }
                Naming::Rename(old) => {
                    let new = old.with_file_name(&text);
                    if new.symlink_metadata().is_ok() {
                        anyhow::bail!(t(
                            "There is a file with this name already",
                            "Soubor s tímto jménem už existuje",
                        ));
                    }
                    fs::rename(&old, &new)?;
                    for index in 0..self.documents.len() {
                        let path = self.documents[index].path.clone();
                        let inside =
                            path.and_then(|path| Some(path.strip_prefix(&old).ok()?.to_path_buf()));
                        if let Some(rest) = inside {
                            let path = if rest.as_os_str().is_empty() {
                                new.clone()
                            } else {
                                new.join(rest)
                            };
                            self.documents[index].path = Some(path);
                            self.find_language(index);
                        }
                    }
                    self.look_at_disk();
                    self.tree_at = self
                        .tree
                        .show(&new, self.values.on("files.hidden"))
                        .unwrap_or(0);
                }
                Naming::Install => {
                    self.installing = true;
                    self.in_background(move |sender| {
                        let _ = sender.send(Message::Installed(extensions::install(&text)));
                    });
                }
            }
            Ok(())
        })();
        if let Err(err) = done {
            self.fail(err);
        }
    }

    pub fn trash(&mut self, path: &Path) {
        if let Err(err) = project::trash(path) {
            return self.fail(err);
        }
        // Changed ones stay open, or the changes would be lost.
        let mut index = 0;
        while index < self.documents.len() {
            let document = &self.documents[index];
            let gone = document
                .path
                .as_deref()
                .is_some_and(|open| open.starts_with(path));
            match gone && !document.buffer.is_changed() {
                true => self.drop_document(index),
                false => index += 1,
            }
        }
        self.look_at_disk();
        self.say(t("Moved to the trash", "Přesunuto do koše"));
    }

    // Going around

    /// Remembers this place, to come back later.
    fn leave_trail(&mut self) {
        let Some(document) = self.documents.get(self.current) else {
            return;
        };
        if let Some(path) = document.path.clone() {
            let place = document.buffer.main().head;
            self.trail.truncate(self.trail_at);
            if self.trail.last() != Some(&(path.clone(), place)) {
                self.trail.push((path, place));
            }
            self.trail_at = self.trail.len();
        }
    }

    pub fn jump(&mut self, path: &Path, line: usize, columns: Range<usize>) {
        self.leave_trail();
        if self.open(path)
            && let Some(document) = self.document()
        {
            let from = document.buffer.place(line, columns.start);
            let to = document.buffer.place(line, columns.end);
            document.select(Selection::new(from, to));
        }
    }

    pub fn jump_here(&mut self, line: usize) {
        self.leave_trail();
        if let Some(document) = self.document() {
            document.go_to(line, 0);
            let space = document
                .buffer
                .space_before(line.min(document.buffer.lines() - 1));
            document.go_to(line, space.chars().count());
        }
    }

    fn walk_trail(&mut self, back: bool) {
        if back && self.trail_at == self.trail.len() {
            let count = self.trail.len();
            self.leave_trail();
            self.trail_at = count.min(self.trail.len());
        }
        let at = match back {
            true => self.trail_at.checked_sub(1),
            false => Some(self.trail_at + 1).filter(|at| *at < self.trail.len()),
        };
        if let Some((at, (path, place))) = at.and_then(|at| Some((at, self.trail.get(at)?.clone())))
        {
            self.trail_at = at;
            if self.open(&path)
                && let Some(document) = self.document()
            {
                let place = place.min(document.buffer.len());
                document.select(Selection::at(place));
            }
        }
    }

    /// Looks for the place where the word at the cursor is made: in this file,
    /// and then in all others.
    pub fn go_to_definition(&mut self) {
        let Some(document) = self.documents.get(self.current) else {
            return;
        };
        let word = document.buffer.word_at(document.buffer.main().head);
        let name = document.buffer.slice(word.clone());
        if name.trim().is_empty() || !name.contains(|char: char| char.is_alphanumeric()) {
            return;
        }
        let wanted = project::definition(&name);
        let here = document.buffer.line_of(word.start);
        if let Ok(pattern) = wanted.pattern() {
            let line = |line: &usize| Cow::from(document.buffer.line(*line));
            let mut lines = 0..document.buffer.lines();
            let found = lines.find(|index| *index != here && pattern.is_match(&line(index)));
            if let Some(found) = found {
                return self.jump_here(found);
            }
        }
        if self.root.is_some() {
            self.state.side = Side::Search;
            self.state.side_hidden = false;
            self.search.wanted = wanted;
            self.start_search();
        }
    }

    // Searching

    pub fn start_search(&mut self) {
        self.search.running = None;
        self.search.found.clear();
        self.search.selected = None;
        self.search.problem.clear();
        self.search.number += 1;
        let (Some(root), false) = (self.root.clone(), self.search.wanted.text.is_empty()) else {
            return;
        };
        let pattern = match self.search.wanted.pattern() {
            Ok(pattern) => pattern,
            Err(problem) => {
                self.search.problem = problem;
                return;
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        self.search.running = Some(Stop(stop.clone()));
        let number = self.search.number;
        let hidden = self.values.on("files.hidden");
        let waker = self.waker.clone();
        self.in_background(move |sender| {
            // Somebody who types quickly doesn't need the first letters.
            thread::sleep(Duration::from_millis(80));
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let found = |found| {
                let _ = sender.send(Message::Found(number, found));
                waker.wake();
            };
            project::search(&root, &pattern, hidden, &stop, found);
            let _ = sender.send(Message::Searched(number));
        });
    }

    pub fn show_found(&mut self, index: usize) {
        if let Some(found) = self.search.found.get(index).cloned() {
            self.search.selected = Some(index);
            self.jump(&found.path, found.line, found.from..found.to);
        }
    }

    pub fn replace_in_files(&mut self) {
        let Ok(pattern) = self.search.wanted.pattern() else {
            return;
        };
        let mut paths: Vec<PathBuf> = self
            .search
            .found
            .iter()
            .map(|found| found.path.clone())
            .collect();
        paths.dedup();
        let (with, regex) = (self.search.with.clone(), self.search.wanted.regex);
        let mut count = 0;
        let mut problem = None;
        for path in paths {
            let open = self
                .documents
                .iter_mut()
                .find(|document| document.path.as_deref() == Some(&path));
            match open {
                // An open file is only changed, not saved.
                Some(document) => {
                    let parts = parts_of(document, &pattern, &with, regex);
                    count += parts.len();
                    document.buffer.replace_parts(parts);
                }
                None => match project::replace_in(&path, &pattern, &with, regex) {
                    Ok(number) => count += number,
                    Err(err) => problem = Some(format!("{}: {err}", path.display())),
                },
            }
        }
        self.say(format!("{} {count}", t("Replaced:", "Nahrazeno:")));
        if let Some(problem) = problem {
            self.fail(problem);
        }
        self.start_search();
        self.read_changed();
    }

    pub fn open_find(&mut self, replaces: bool) {
        let Some(document) = self.documents.get(self.current) else {
            return;
        };
        let range = document.buffer.main().range();
        let one_line = document.buffer.line_of(range.start) == document.buffer.line_of(range.end);
        let selected = Some(range).filter(|range| !range.is_empty() && one_line);
        let selected = selected.map(|range| document.buffer.slice(range));
        let find = self.find.get_or_insert_default();
        if let Some(text) = selected {
            find.wanted.text = text;
        }
        find.replaces = replaces;
        find.enter = true;
        find.shown = true;
        self.focus = Focus::Editor;
        // The next letter belongs into the field, even if it comes right now.
        self.typing = true;
    }

    /// Finds all places in the open file, if something changed.
    pub fn update_find(&mut self) {
        let Some(find) = self.find.as_mut().filter(|find| find.shown) else {
            return;
        };
        let Some(document) = self.documents.get_mut(self.current) else {
            find.found.clear();
            return;
        };
        let now = (document.id, document.buffer.version(), find.wanted.clone());
        if find.known.as_ref() == Some(&now) {
            return;
        }
        let typed = find.known.as_ref().is_some_and(|known| known.2 != now.2);
        find.known = Some(now);
        find.found.clear();
        find.problem.clear();
        if find.wanted.text.is_empty() {
            return;
        }
        match find.wanted.pattern() {
            Ok(pattern) => find.found = places_of(document, &pattern),
            Err(problem) => find.problem = problem,
        }
        let start = document.buffer.main().range().start;
        let next = find.found.partition_point(|range| range.start < start);
        find.current = if next < find.found.len() { next } else { 0 };
        if typed && let Some(range) = find.found.get(find.current) {
            document.select(Selection::new(range.start, range.end));
        }
    }

    pub fn find_step(&mut self, back: bool) {
        if self.find.is_none() {
            return self.open_find(false);
        }
        if let Some(find) = &mut self.find {
            find.shown = true;
        }
        self.update_find();
        let (Some(find), Some(document)) = (&mut self.find, self.documents.get_mut(self.current))
        else {
            return;
        };
        let count = find.found.len();
        if count == 0 {
            return;
        }
        let range = document.buffer.main().range();
        find.current = match back {
            true => find
                .found
                .partition_point(|other| other.start < range.start)
                .checked_sub(1)
                .unwrap_or(count - 1),
            false => {
                let past = |other: &Range<usize>| other.start < range.end || *other == range;
                find.found.partition_point(past) % count
            }
        };
        let range = find.found[find.current].clone();
        document.select(Selection::new(range.start, range.end));
    }

    pub fn replace_one(&mut self) {
        let (Some(find), Some(document)) = (&self.find, self.documents.get_mut(self.current))
        else {
            return;
        };
        if document.locked.is_some() {
            return;
        }
        let range = document.buffer.main().range();
        if find.found.contains(&range)
            && let Ok(pattern) = find.wanted.pattern()
        {
            let text = document.buffer.slice(range.clone());
            let new = match find.wanted.regex {
                true => pattern.replace(&text, find.with.as_str()).into_owned(),
                false => find.with.clone(),
            };
            document.buffer.replace_part(range, &new);
        }
        self.find_step(false);
    }

    pub fn replace_all(&mut self) {
        let (Some(find), Some(document)) = (&self.find, self.documents.get_mut(self.current))
        else {
            return;
        };
        if document.locked.is_some() {
            return;
        }
        if let Ok(pattern) = find.wanted.pattern() {
            let parts = parts_of(document, &pattern, &find.with, find.wanted.regex);
            let count = parts.len();
            document.buffer.replace_parts(parts);
            self.say(format!("{} {count}", t("Replaced:", "Nahrazeno:")));
        }
    }

    pub fn select_found(&mut self) {
        if let (Some(find), Some(document)) = (&self.find, self.documents.get_mut(self.current))
            && !find.found.is_empty()
        {
            let all = find
                .found
                .iter()
                .map(|range| Selection::new(range.start, range.end));
            document.buffer.selections = all.collect();
            self.leave_field = true;
            self.focus = Focus::Editor;
        }
    }

    // Suggestions

    /// Words from the open files, of the language, and snippets.
    pub fn find_suggestions(&mut self, asked: bool) {
        self.suggest = None;
        let Some(document) = self.documents.get(self.current) else {
            return;
        };
        let range = document.buffer.typed_word();
        let typed = document.buffer.slice(range.clone());
        if typed.is_empty() && !asked || typed.starts_with(|char: char| char.is_ascii_digit()) {
            return;
        }
        let language = document.language_name();
        let lower = typed.to_lowercase();
        let mut all: Vec<(String, String, bool)> = Vec::new();
        let used = self
            .extensions
            .iter()
            .filter(|extension| extension.is_used());
        for snippet in used.flat_map(|extension| &extension.snippet) {
            if snippet.fits(language) && snippet.word.to_lowercase().starts_with(&lower) {
                all.push((snippet.word.clone(), snippet.help.clone(), true));
            }
        }
        // How often a word is used says how likely it is.
        let mut words: HashMap<String, usize> = HashMap::new();
        let mut look = |text: &str, worth: usize| {
            let words_in = text.split(|char: char| !char.is_alphanumeric() && char != '_');
            for word in words_in {
                let fits = word.len() > typed.len()
                    && word.len() < 80
                    && !word.starts_with(|char: char| char.is_ascii_digit())
                    && starts_with(word, &lower);
                if fits {
                    *words.entry(word.into()).or_default() += worth;
                }
            }
        };
        // Close to the cursor only, in case the file is very long.
        let (from, to) = (
            range.start.saturating_sub(300_000),
            document.buffer.len().min(range.end + 300_000),
        );
        look(&document.buffer.slice(from..range.start), 3);
        look(&document.buffer.slice(range.end..to), 3);
        for other in &self.documents {
            if other.id != document.id
                && other.language_name() == language
                && other.buffer.len() < 500_000
            {
                look(&other.buffer.text().to_string(), 1);
            }
        }
        if let Some(language) = &document.language {
            for word in [&language.keywords, &language.types, &language.constants]
                .into_iter()
                .flatten()
            {
                look(word, 2);
            }
        }
        let mut words: Vec<(String, usize)> = words.into_iter().collect();
        words.sort_by(|a, b| {
            let exact = |word: &str| !word.starts_with(&typed);
            (exact(&a.0), b.1, a.0.len(), &a.0).cmp(&(exact(&b.0), a.1, b.0.len(), &b.0))
        });
        all.extend(
            words
                .into_iter()
                .take(40)
                .map(|(word, _)| (word, String::new(), false)),
        );
        if !all.is_empty() {
            self.suggest = Some(Suggest { all, selected: 0 });
        }
    }

    pub fn use_suggestion(&mut self, index: usize) {
        let Some(suggest) = self.suggest.take() else {
            return;
        };
        let Some((word, _, snippet)) = suggest.all.into_iter().nth(index) else {
            return;
        };
        if snippet {
            self.use_snippet(&word);
        } else if let Some(document) = self.document() {
            let range = document.buffer.typed_word();
            document.buffer.replace_part(range, &word);
            document.sight.follow = Follow::Near;
        }
    }

    /// Replaces a word by the text it stands for.
    fn use_snippet(&mut self, word: &str) -> bool {
        let Some(document) = self.documents.get_mut(self.current) else {
            return false;
        };
        let language = document.language_name();
        let used = self
            .extensions
            .iter()
            .filter(|extension| extension.is_used());
        let mut snippets = used.flat_map(|extension| &extension.snippet);
        let Some(snippet) = snippets.find(|snippet| snippet.word == word && snippet.fits(language))
        else {
            return false;
        };
        let range = document.buffer.typed_word();
        let line = document.buffer.line_of(range.start);
        // Further lines start where this one does, with the indentation of
        // the file.
        let space = document.buffer.space_before(line);
        let unit = document.buffer.indent.text();
        let text = snippet
            .text
            .replace('\t', &unit)
            .replace('\n', &format!("\n{space}"));
        let cursor = text.find("$0").map(|at| text[..at].chars().count());
        let text = text.replace("$0", "");
        let start = range.start;
        document.buffer.replace_part(range, &text);
        if let Some(cursor) = cursor {
            document.buffer.selections = vec![Selection::at(start + cursor)];
        }
        document.sight.follow = Follow::Near;
        true
    }

    // Building

    pub fn run_step(&mut self, step: Step) {
        if self.values.on("build.save") && !self.save_all() {
            return;
        }
        let document = self.documents.get(self.current);
        let file = document.and_then(|document| document.path.as_deref());
        let language = document.and_then(|document| document.language.as_ref());
        let task = tasks::find(&self.languages, language, file, self.root.as_deref(), step);
        let Some(task) = task else {
            let text = match file {
                None => t("Save the file first", "Nejdřív uložte soubor"),
                Some(_) => t(
                    "rcode doesn't know how to do that with this file. An extension can tell it.",
                    "rcode neví, jak to s tímto souborem udělat. Může mu to říct rozšíření.",
                ),
            };
            return self.say(text);
        };
        let verb = match step {
            Step::Build => t("Build", "Sestavení"),
            Step::Run => t("Run", "Spuštění"),
            Step::Test => t("Test", "Test"),
        };
        self.run_task(
            format!("{verb}: {}", task.name),
            &task.command,
            task.folder,
            step,
        );
    }

    fn run_task(&mut self, name: String, command: &str, folder: PathBuf, step: Step) {
        // One place for all of them. What still runs there is stopped.
        self.shells.retain(|shell| shell.task.is_none());
        self.problems.clear();
        self.problem = None;
        // Shows what was started, as a shell would.
        let line = format!(
            "printf '\\033[2m$ %s\\033[0m\\n' {}; {command}",
            tasks::quoted(command)
        );
        let program = Some(("sh".into(), vec!["-c".into(), line]));
        let running = Running {
            step,
            folder: folder.clone(),
            started: Instant::now(),
            took: None,
            failed: false,
            looked: Instant::now(),
        };
        if self.add_shell(program, Some(folder), name, Some(running)) && step == Step::Run {
            // It may want to know something.
            self.focus = Focus::Panel;
            self.leave_field = true;
        }
    }

    fn add_shell(
        &mut self,
        command: Option<(String, Vec<String>)>,
        folder: Option<PathBuf>,
        name: String,
        task: Option<Running>,
    ) -> bool {
        let options = terminal::Options {
            command,
            folder: folder.or_else(|| self.root.clone()).or_else(env::home_dir),
            env: HashMap::from([("TERM_PROGRAM".into(), "rcode".into())]),
            history: self.values.number("performance.history") as usize,
        };
        match Terminal::new(options, self.shell_style.clone(), self.waker.clone()) {
            Ok(terminal) => {
                let id = self.next_shell;
                self.next_shell += 1;
                self.shells.push(Shell {
                    id,
                    terminal,
                    name,
                    task,
                });
                self.shell = Some(id);
                self.panel = true;
                true
            }
            Err(err) => {
                self.fail(err);
                false
            }
        }
    }

    pub fn new_terminal(&mut self) {
        let document = self.documents.get(self.current);
        let folder =
            document.and_then(|document| Some(document.path.as_ref()?.parent()?.to_path_buf()));
        let folder = self.root.clone().or(folder);
        if self.add_shell(None, folder, t("Terminal", "Terminál").into(), None) {
            self.focus = Focus::Panel;
            self.leave_field = true;
        }
    }

    pub fn shell(&mut self) -> Option<&mut Shell> {
        let id = self.shell?;
        self.shells.iter_mut().find(|shell| shell.id == id)
    }

    pub fn close_shell(&mut self, id: usize) {
        let index = self.shells.iter().position(|shell| shell.id == id);
        self.shells.retain(|shell| shell.id != id);
        if self.shell == Some(id) {
            let next = index.map(|index| index.min(self.shells.len().saturating_sub(1)));
            self.shell = next
                .and_then(|next| self.shells.get(next))
                .map(|shell| shell.id);
            if self.shell.is_none() {
                self.focus = Focus::Editor;
                self.panel = !self.problems.is_empty();
            }
        }
    }

    pub fn is_running(&self) -> bool {
        let running = |shell: &Shell| shell.task.as_ref().is_some_and(|task| task.took.is_none());
        self.shells.iter().any(running)
    }

    fn update_shells(&mut self, win: &mut Win) {
        let mut ended = Vec::new();
        let mut problems = None;
        let mut done = None;
        for shell in &mut self.shells {
            let (fresh, happened) = shell.terminal.update(win);
            if fresh || !happened.is_empty() {
                win.redraw();
            }
            let over = happened.contains(&Happened::Ended);
            let Some(task) = &mut shell.task else {
                if over {
                    ended.push(shell.id);
                }
                continue;
            };
            let now = Instant::now();
            // Something that watches the files never ends, so look sometimes.
            if over || (fresh && now - task.looked > Duration::from_secs(1)) {
                task.looked = now;
                problems = Some(tasks::problems(&shell.terminal.all_text(), &task.folder));
            }
            if over && task.took.is_none() {
                let took = task.started.elapsed();
                task.took = Some(took);
                let status = shell.terminal.ended().flatten();
                task.failed = !status.is_some_and(|status| status.success());
                done = Some((task.failed, took, shell.name.clone(), task.step));
            }
        }
        if let Some(problems) = problems {
            self.problems = problems;
            self.problem = None;
        }
        for id in ended {
            self.close_shell(id);
        }
        if let Some((failed, took, name, step)) = done {
            let result = match failed {
                true => t("failed", "nepovedlo se"),
                false => t("done", "hotovo"),
            };
            self.say(format!("{name}: {result} ({:.1} s)", took.as_secs_f32()));
            // After building, the list says more than all the output.
            if failed && step == Step::Build && !self.problems.is_empty() {
                self.shell = None;
            }
            if self.focus == Focus::Panel {
                self.focus = Focus::Editor;
            }
            // The program may have made or changed files.
            self.look_at_disk();
            win.redraw();
        }
    }

    pub fn show_problem(&mut self, index: usize) {
        if let Some(problem) = self.problems.get(index).cloned() {
            self.problem = Some(index);
            self.jump(&problem.path, problem.line, problem.column..problem.column);
            self.say(problem.text);
        }
    }

    // Extension commands

    /// All that fit to the open file: which extension, and which command.
    pub fn extra_commands(&self) -> Vec<(usize, usize)> {
        let language = self
            .documents
            .get(self.current)
            .map_or("", Document::language_name);
        let mut all = Vec::new();
        for (index, extension) in self.extensions.iter().enumerate() {
            for (number, command) in extension.command.iter().enumerate() {
                if extension.is_used() && command.fits(language) {
                    all.push((index, number));
                }
            }
        }
        all
    }

    pub fn run_extra(&mut self, (extension, command): (usize, usize)) {
        let known = self
            .extensions
            .get(extension)
            .and_then(|extension| extension.command.get(command));
        let Some(command) = known.cloned() else {
            return;
        };
        let document = self.documents.get(self.current);
        let path = document.and_then(|document| document.path.clone());
        let line = match &path {
            Some(path) => tasks::fill(&command.run, path),
            None => command.run.clone(),
        };
        let folder = path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let folder = folder
            .or_else(|| self.root.clone())
            .or_else(env::home_dir)
            .unwrap_or_default();
        if command.output == Output::Terminal {
            return self.run_task(command.name, &line, folder, Step::Build);
        }
        let selected = document.map(|document| document.buffer.main().range());
        let everything = document.map_or(0..0, |document| 0..document.buffer.len());
        let range = match command.input {
            Input::Selection => selected
                .filter(|range| !range.is_empty())
                .unwrap_or(everything),
            Input::File => everything,
            Input::Nothing => selected.unwrap_or(0..0),
        };
        let text = match (document, command.input) {
            (Some(document), Input::Selection | Input::File) => {
                document.buffer.slice(range.clone())
            }
            _ => String::new(),
        };
        let (id, version) =
            document.map_or((0, 0), |document| (document.id, document.buffer.version()));
        self.in_background(move |sender| {
            let _ = sender.send(Message::Filtered(Filtered {
                document: id,
                version,
                range,
                output: command.output,
                result: extensions::filter(&line, &text, &folder),
            }));
        });
    }

    fn filtered(&mut self, done: Filtered) {
        let text = match done.result {
            Ok(text) => text,
            Err(err) => return self.fail(err),
        };
        match done.output {
            Output::Message => return self.fail(text.trim()),
            Output::Nothing | Output::Terminal => return,
            Output::Replace | Output::Insert => {}
        }
        let Some(index) = self.by_id(done.document) else {
            return;
        };
        let document = &mut self.documents[index];
        if document.locked.is_some() || document.buffer.version() != done.version {
            return self.say(t(
                "The text changed in the meantime, so nothing was replaced",
                "Text se mezitím změnil, takže se nic nenahradilo",
            ));
        }
        match done.output {
            Output::Insert => document.buffer.insert(text.trim_end_matches('\n')),
            _ if done.range == (0..document.buffer.len()) => document.buffer.set_text(&text),
            _ => {
                // Programs end their output with a new line, a selection may not.
                let ends = document.buffer.slice(done.range.clone()).ends_with('\n');
                let text = if ends {
                    &text
                } else {
                    text.trim_end_matches('\n')
                };
                document.buffer.replace_part(done.range, text);
            }
        }
        document.sight.follow = Follow::Near;
    }

    // Keys and commands

    /// Every command has a shortcut in the settings, even if it is empty.
    pub fn commands(&self) -> Vec<(String, String, String)> {
        let rows = self.description.pages.iter().flat_map(|page| &page.rows);
        let keys = rows.filter(|row| row.kind == Kind::Keys);
        keys.filter_map(|row| {
            let id = row.key.strip_prefix("keys.")?;
            let shortcut = self.values.text(&row.key);
            Some((id.into(), row.name.get().into(), shortcut.into()))
        })
        .collect()
    }

    fn action_of(&self, key: &KeyPress) -> Option<String> {
        if let Some(action) = self.values.action(&key.shortcut) {
            return Some(action.into());
        }
        // Shift and other layouts put different characters on the same key.
        let other = by_place(key)?;
        self.values.action(&other).map(Into::into)
    }

    pub fn act(&mut self, action: &str, win: &mut Win) {
        self.suggest = None;
        match action {
            "new" => self.new_file(),
            "open" => self.pick(What::Browse { folders: false }),
            "open_folder" => self.pick(What::Browse { folders: true }),
            "save" => {
                self.save(self.current);
            }
            "save_as" => self.ask_save_as(),
            "save_all" => {
                self.save_all();
            }
            "close" => self.close(self.current),
            "reopen" => {
                if let Some((path, line)) = self.closed.pop()
                    && self.open(&path)
                    && let Some(document) = self.document()
                {
                    document.go_to(line, 0);
                }
            }
            "new_window" => {
                let program = env::current_exe().unwrap_or_else(|_| "rcode".into());
                match Command::new(program).arg("--new").spawn() {
                    // Waits for it, so that it doesn't stay as a zombie.
                    Ok(mut child) => drop(thread::spawn(move || child.wait())),
                    Err(err) => self.fail(err),
                }
            }
            "quick_open" => self.pick(What::Files),
            "commands" => self.pick(What::Commands),
            "line" => self.pick(What::Line),
            "symbol" => self.pick(What::Symbols),
            "language" => self.pick(What::Languages),
            "colors" => self.pick(What::Colors),
            "definition" => self.go_to_definition(),
            "back" => self.walk_trail(true),
            "forward" => self.walk_trail(false),
            "next_tab" | "previous_tab" => {
                let count = self.documents.len();
                if count > 0 {
                    let step = if action == "next_tab" { 1 } else { count - 1 };
                    self.show((self.current + step) % count);
                }
            }
            "find" => self.open_find(false),
            "replace" => self.open_find(true),
            "find_next" => self.find_step(false),
            "find_previous" => self.find_step(true),
            "find_files" => {
                let document = self.documents.get(self.current);
                let range = document.map(|document| document.buffer.main().range());
                if let (Some(document), Some(range)) = (document, range)
                    && !range.is_empty()
                    && range.len() < 200
                {
                    let text = document.buffer.slice(range);
                    if !text.contains('\n') && text != self.search.wanted.text {
                        self.search.wanted = Wanted {
                            text,
                            ..Default::default()
                        };
                        self.start_search();
                    }
                }
                self.show_side(Side::Search, win);
            }
            "sidebar" => {
                self.state.side_hidden = !self.state.side_hidden;
                if self.state.side_hidden && self.focus == Focus::Side {
                    self.focus = Focus::Editor;
                }
            }
            "files" => self.show_side(Side::Files, win),
            "extensions" => self.show_side(Side::Extensions, win),
            "panel" => {
                self.panel = !self.panel;
                if self.panel && self.shells.is_empty() && self.problems.is_empty() {
                    self.new_terminal();
                } else if !self.panel && self.focus == Focus::Panel {
                    self.focus = Focus::Editor;
                }
            }
            "terminal" => match self.focus {
                Focus::Panel => self.focus = Focus::Editor,
                _ => {
                    self.panel = true;
                    self.leave_field = true;
                    self.focus = Focus::Panel;
                    let own = self.shells.iter().rev().find(|shell| shell.task.is_none());
                    match (self.shell, own.map(|shell| shell.id)) {
                        (Some(_), _) => {}
                        (None, Some(id)) => self.shell = Some(id),
                        (None, None) => self.new_terminal(),
                    }
                }
            },
            "new_terminal" => self.new_terminal(),
            "problems" => {
                self.panel = !(self.panel && self.shell.is_none());
                self.shell = None;
            }
            "build" => self.run_step(Step::Build),
            "run" => self.run_step(Step::Run),
            "test" => self.run_step(Step::Test),
            "stop" => {
                let running =
                    |shell: &&Shell| shell.task.as_ref().is_some_and(|task| task.took.is_none());
                let id = self.shells.iter().find(running).map(|shell| shell.id);
                if let Some(id) = id {
                    self.close_shell(id);
                    self.say(t("Stopped", "Zastaveno"));
                }
            }
            "next_problem" | "previous_problem" => {
                let count = self.problems.len();
                if count == 0 {
                    return self.say(t("There are no problems", "Žádné problémy"));
                }
                let next = match (self.problem, action == "next_problem") {
                    (None, true) => 0,
                    (None, false) => count - 1,
                    (Some(now), true) => (now + 1) % count,
                    (Some(now), false) => (now + count - 1) % count,
                };
                self.show_problem(next);
            }
            "larger" | "smaller" => {
                self.larger += if action == "larger" { 1.0 } else { -1.0 };
                self.larger = self.larger.clamp(-8.0, 30.0);
                self.use_settings();
            }
            "fullscreen" => win.set_fullscreen(!win.fullscreen),
            "settings" => {
                self.settings = match self.settings {
                    Some(_) => None,
                    None => Some(SettingsPage::new(self.description.clone())),
                };
            }
            other => match other.strip_prefix("extra ") {
                Some(which) => {
                    let mut parts = which.split(' ').filter_map(|part| part.parse().ok());
                    if let (Some(extension), Some(command)) = (parts.next(), parts.next()) {
                        self.run_extra((extension, command));
                    }
                }
                None => self.edit(other, win),
            },
        }
    }

    fn show_side(&mut self, side: Side, _win: &mut Win) {
        // The same key goes back to the text.
        if self.state.side == side && self.focus == Focus::Side && !self.state.side_hidden {
            self.focus = Focus::Editor;
            self.leave_field = true;
            return;
        }
        self.state.side = side;
        self.state.side_hidden = false;
        self.focus = Focus::Side;
        self.leave_field = true;
        self.typing = side == Side::Search;
    }

    /// Commands that do something with the text.
    fn edit(&mut self, action: &str, win: &mut Win) {
        let Some(document) = self.documents.get_mut(self.current) else {
            return;
        };
        let changes = [
            "undo",
            "redo",
            "cut",
            "paste",
            "comment",
            "line_up",
            "line_down",
            "copy_up",
            "copy_down",
            "delete_line",
            "line_below",
            "line_above",
            "indent",
            "outdent",
        ];
        if let Some(why) = document
            .locked
            .clone()
            .filter(|_| changes.contains(&action))
        {
            return self.say(why);
        }
        let buffer = &mut document.buffer;
        match action {
            "undo" => drop(buffer.undo()),
            "redo" => drop(buffer.redo()),
            "copy" => win.copy_text(buffer.copied()),
            "cut" => {
                win.copy_text(buffer.copied());
                buffer.cut();
            }
            "paste" => win.paste(),
            "comment" => {
                let language = document.language.clone().unwrap_or_default();
                let known = !language.comment.is_empty() || language.block().is_some();
                let mark = if known {
                    language.comment.as_str()
                } else {
                    "#"
                };
                buffer.toggle_comment(mark, language.block());
            }
            "line_up" => buffer.move_lines(false),
            "line_down" => buffer.move_lines(true),
            "copy_up" => buffer.copy_lines(false),
            "copy_down" => buffer.copy_lines(true),
            "delete_line" => buffer.delete_lines(),
            "line_below" => buffer.open_line(false),
            "line_above" => buffer.open_line(true),
            "indent" => buffer.indent_lines(),
            "outdent" => buffer.outdent_lines(),
            "select_all" => return buffer.select_all(),
            "select_line" => buffer.select_line(),
            "next_same" => buffer.select_next(),
            "all_same" => return buffer.select_same(),
            "select_more" => return buffer.select_more(),
            "cursor_up" => buffer.add_cursor_line(false),
            "cursor_down" => buffer.add_cursor_line(true),
            "bracket" => {
                if let Some((_, other)) = buffer.brackets() {
                    buffer.selections = vec![Selection::at(other)];
                }
            }
            "complete" => return self.find_suggestions(true),
            _ => return,
        }
        document.sight.follow = Follow::Near;
    }

    fn editor_key(&mut self, key: &KeyPress, win: &mut Win) -> bool {
        if let Some(suggest) = &mut self.suggest {
            let count = suggest.all.len();
            match key.key {
                Some(Key::Down) => suggest.selected = (suggest.selected + 1) % count,
                Some(Key::Up) => suggest.selected = (suggest.selected + count - 1) % count,
                Some(Key::Enter | Key::Tab) if !key.shift => {
                    let selected = suggest.selected;
                    self.use_suggestion(selected);
                }
                Some(Key::Escape) => self.suggest = None,
                _ => return self.plain_key(key, win),
            }
            return true;
        }
        self.plain_key(key, win)
    }

    fn plain_key(&mut self, key: &KeyPress, _win: &mut Win) -> bool {
        let pairs = self.values.on("edit.pairs");
        let suggests = self.values.on("edit.suggest");
        let Some(document) = self.documents.get_mut(self.current) else {
            return false;
        };
        let lines = document.sight.fits.saturating_sub(2).max(1) as isize;
        let types = !key.ctrl
            && !key.logo
            && !key.text.is_empty()
            && !key.text.chars().any(char::is_control);
        let changes = types
            || matches!(
                key.key,
                Some(Key::Enter | Key::Tab | Key::Backspace | Key::Delete)
            );
        if changes && let Some(why) = document.locked.clone() {
            self.say(why);
            return true;
        }
        let buffer = &mut document.buffer;
        let moves = match (key.key, key.ctrl) {
            _ if key.alt || key.logo => None,
            (Some(Key::Left), false) => Some(Move::Left),
            (Some(Key::Right), false) => Some(Move::Right),
            (Some(Key::Left), true) => Some(Move::WordLeft),
            (Some(Key::Right), true) => Some(Move::WordRight),
            (Some(Key::Up), false) => Some(Move::Lines(-1)),
            (Some(Key::Down), false) => Some(Move::Lines(1)),
            (Some(Key::PageUp), _) => Some(Move::Lines(-lines)),
            (Some(Key::PageDown), _) => Some(Move::Lines(lines)),
            (Some(Key::Home), false) => Some(Move::LineStart),
            (Some(Key::End), false) => Some(Move::LineEnd),
            (Some(Key::Home), true) => Some(Move::FileStart),
            (Some(Key::End), true) => Some(Move::FileEnd),
            _ => None,
        };
        let mut look_for_words = false;
        if let Some(way) = moves {
            buffer.move_all(way, key.shift);
        } else {
            match key.key {
                Some(Key::Enter) if !key.ctrl => buffer.new_line(),
                Some(Key::Tab) if key.shift => buffer.outdent_lines(),
                Some(Key::Tab) if !key.ctrl => {
                    let word = buffer.slice(buffer.typed_word());
                    let ready = buffer.selections.len() == 1 && buffer.main().is_empty();
                    if ready && !word.is_empty() && self.use_snippet(&word) {
                        return true;
                    }
                    if let Some(document) = self.document() {
                        document.buffer.tab();
                    }
                }
                Some(Key::Backspace) => {
                    let way = if key.ctrl { Move::WordLeft } else { Move::Left };
                    buffer.delete(way, pairs);
                    look_for_words = self.suggest.is_some();
                }
                Some(Key::Delete) => {
                    let way = if key.ctrl {
                        Move::WordRight
                    } else {
                        Move::Right
                    };
                    buffer.delete(way, pairs);
                }
                Some(Key::Escape) => {
                    let main = buffer.main();
                    if buffer.selections.len() > 1 {
                        buffer.selections = vec![main];
                    } else if let Some(find) = self.find.as_mut().filter(|find| find.shown) {
                        find.shown = false;
                    } else {
                        buffer.selections = vec![Selection::at(main.head)];
                        self.message = None;
                    }
                }
                _ if types => {
                    for char in key.text.chars() {
                        buffer.type_char(char, pairs);
                    }
                    let word = |char: char| char.is_alphanumeric() || char == '_';
                    let long = buffer.typed_word().len() > 1 || self.suggest.is_some();
                    look_for_words = suggests && long && key.text.chars().all(word);
                }
                _ => return false,
            }
        }
        self.suggest = None;
        if look_for_words {
            self.find_suggestions(false);
        }
        if let Some(document) = self.document() {
            if document.sight.follow == Follow::No {
                document.sight.follow = Follow::Near;
            }
            document.sight.typed = Some(Instant::now());
        }
        self.blink_off = false;
        true
    }

    /// The files on the left with the keyboard.
    fn tree_key(&mut self, key: &KeyPress) -> bool {
        let count = self.tree.rows.len();
        let hidden = self.values.on("files.hidden");
        let Some(row) = self.tree.rows.get(self.tree_at).cloned() else {
            return key.key == Some(Key::Escape) && self.back_to_text();
        };
        match key.key {
            Some(Key::Down) => self.tree_at = (self.tree_at + 1).min(count - 1),
            Some(Key::Up) => self.tree_at = self.tree_at.saturating_sub(1),
            Some(Key::PageDown) => self.tree_at = (self.tree_at + 15).min(count - 1),
            Some(Key::PageUp) => self.tree_at = self.tree_at.saturating_sub(15),
            Some(Key::Home) => self.tree_at = 0,
            Some(Key::End) => self.tree_at = count - 1,
            Some(Key::Right) if row.folder && !row.open => self.tree.toggle(&row.path, hidden),
            Some(Key::Right) => self.tree_at = (self.tree_at + 1).min(count - 1),
            Some(Key::Left) if row.open => self.tree.toggle(&row.path, hidden),
            Some(Key::Left) => {
                let above = self.tree.rows[..self.tree_at]
                    .iter()
                    .rposition(|other| other.depth < row.depth);
                self.tree_at = above.unwrap_or(self.tree_at);
            }
            Some(Key::Enter) if row.folder => self.tree.toggle(&row.path, hidden),
            Some(Key::Enter) => {
                self.leave_trail();
                self.open(&row.path);
            }
            Some(Key::Delete) => self.over = Some(Over::Trash(row.path)),
            Some(Key::Escape) => return self.back_to_text(),
            _ if key.shortcut == "F2" => self.tree_act("tree rename"),
            _ => {
                let char = key
                    .text
                    .chars()
                    .next()
                    .filter(|char| char.is_alphanumeric());
                let (Some(char), false) = (char, key.ctrl || key.alt || key.logo) else {
                    return false;
                };
                // A letter goes to the next name that starts with it.
                let after = (self.tree_at + 1..count).chain(0..=self.tree_at);
                let starts = |index: &usize| {
                    starts_with(
                        &self.tree.rows[*index].name,
                        &char.to_lowercase().to_string(),
                    )
                };
                self.tree_at = after.into_iter().find(starts).unwrap_or(self.tree_at);
            }
        }
        self.tree_follow = true;
        true
    }

    /// Commands of the menu of the files.
    pub fn tree_act(&mut self, action: &str) {
        let folder = self.chosen_folder();
        let row = self.tree.rows.get(self.tree_at).cloned();
        let name = |title, text: String, what| Some(Over::Name { title, text, what });
        match (action, row) {
            ("tree file", _) => {
                let title = t("New file", "Nový soubor");
                self.over = name(title, String::new(), Naming::File(folder));
            }
            ("tree folder", _) => {
                let title = t("New folder", "Nová složka");
                self.over = name(title, String::new(), Naming::Folder(folder));
            }
            ("tree rename", Some(row)) => {
                let title = t("Rename", "Přejmenovat");
                self.over = name(title, row.name, Naming::Rename(row.path));
            }
            ("tree trash", Some(row)) => self.over = Some(Over::Trash(row.path)),
            ("tree show", Some(row)) => {
                let folder = if row.folder { row.path.clone() } else { folder };
                start_for(&folder);
            }
            ("tree refresh", _) => self.look_at_disk(),
            _ => {}
        }
    }

    pub fn back_to_text(&mut self) -> bool {
        self.focus = Focus::Editor;
        self.leave_field = true;
        true
    }

    // The list for going somewhere

    pub fn pick(&mut self, what: What) {
        if what == What::Files {
            self.read_files();
        }
        self.leave_field = true;
        self.picker = Some(Picker::new(what, self));
    }

    pub fn go(&mut self, go: Go, win: &mut Win) {
        self.picker = None;
        self.leave_field = true;
        match go {
            Go::Nothing => {}
            Go::File(path) => {
                self.leave_trail();
                self.open(&path);
            }
            Go::Act(action) => self.act(&action, win),
            Go::Line(line) => self.jump_here(line),
            Go::Language(name) => self.set_language(&name),
            Go::Colors(name) => self.set("look.colors", name.into()),
            Go::OpenFolder(path) => self.open_folder(path),
            // The picker handles these itself.
            Go::Into(_) => {}
        }
    }

    fn read_messages(&mut self, win: &mut Win) {
        while let Ok(message) = self.messages.try_recv() {
            win.redraw();
            match message {
                Message::Syntaxes(syntaxes, problems) => {
                    self.syntaxes = Some(syntaxes);
                    for index in 0..self.documents.len() {
                        self.documents[index].highlight.clear();
                        self.find_language(index);
                    }
                    if let Some(problem) = problems.first() {
                        self.say(problem.clone());
                    }
                }
                Message::Files(files) => {
                    self.files = files;
                    if let Some(mut picker) = self.picker.take() {
                        picker.refresh(self);
                        self.picker = Some(picker);
                    }
                }
                Message::Found(number, found) if number == self.search.number => {
                    // Sorted by file, wherever a thread was faster.
                    let at = self
                        .search
                        .found
                        .partition_point(|other| other.path < found[0].path);
                    self.search.found.splice(at..at, found);
                    if let Some(selected) = &mut self.search.selected {
                        *selected = 0;
                    }
                }
                Message::Searched(number) if number == self.search.number => {
                    self.search.running = None;
                }
                Message::Found(..) | Message::Searched(_) => {}
                Message::Marks(id, marks) => {
                    if let Some(index) = self.by_id(id) {
                        self.documents[index].marks = marks;
                    }
                }
                Message::Changed(changed) => self.changed = changed,
                Message::Filtered(done) => self.filtered(done),
                Message::Installed(result) => {
                    self.installing = false;
                    match result {
                        Ok(_) => {
                            self.reload_extensions();
                            self.say(t(
                                "The extension is installed",
                                "Rozšíření je nainstalované",
                            ));
                        }
                        Err(err) => self.fail(err),
                    }
                }
            }
        }
    }
}

impl Program for Rcode {
    fn draw(&mut self, ui: &mut Ui, win: &mut Win) {
        self.draw_window(ui, win);
        self.typing = ui.memory.focus.is_some();
    }

    fn look(&self) -> Look {
        self.values.look()
    }

    fn key(&mut self, key: &KeyPress, win: &mut Win) -> bool {
        let used = self.handle_key(key, win);
        if used {
            win.redraw();
        }
        used
    }

    fn pasted(&mut self, what: Pasted, _win: &mut Win) {
        let text = match what {
            Pasted::Text(text) => text,
            Pasted::Files(paths, _) => {
                if self.focus != Focus::Panel {
                    for path in paths.iter().filter(|path| path.is_file()) {
                        self.open(path);
                    }
                    return;
                }
                let paths: Vec<String> = paths
                    .iter()
                    .map(|path| tasks::quoted(&path.to_string_lossy()))
                    .collect();
                paths.join(" ")
            }
        };
        if self.focus == Focus::Panel {
            if let Some(shell) = self.shell() {
                shell.terminal.paste(&text);
            }
        } else if let Some(document) = self.document() {
            if document.locked.is_none() {
                document.buffer.paste(&text);
                document.sight.follow = Follow::Near;
            }
        }
    }

    fn woken(&mut self, win: &mut Win) {
        self.read_messages(win);
        self.update_shells(win);
        if self.focus == Focus::Panel {
            if let Some(shell) = self.shell() {
                shell.terminal.blink(win);
            }
        } else if win.focused && !self.typing {
            self.blink_off = !self.blink_off && self.blinks();
            win.redraw();
        }
    }

    fn settings_changed(&mut self, win: &mut Win) {
        self.values = Values::read(&self.description);
        self.use_settings();
        win.redraw();
    }

    fn focused(&mut self, focused: bool, win: &mut Win) {
        self.blink_off = false;
        if let Some(shell) = self.shell() {
            shell.terminal.focus(focused);
        }
        if focused {
            self.look_at_disk();
        } else {
            if self.values.on("save.auto") {
                self.save_all();
            }
            self.keep_state();
        }
        win.redraw();
    }

    fn may_close(&mut self, _win: &mut Win) -> bool {
        if self.quitting {
            return true;
        }
        let unsaved = self.unsaved();
        if unsaved.is_empty() {
            self.keep_state();
            return true;
        }
        self.settings = None;
        self.picker = None;
        self.over = Some(Over::Unsaved(unsaved, Then::Quit));
        false
    }
}

impl Rcode {
    fn handle_key(&mut self, key: &KeyPress, win: &mut Win) -> bool {
        if self.over.is_some() || self.picker.is_some() {
            return false;
        }
        let old = |(_, time): &(String, Instant)| time.elapsed() > Duration::from_secs(5);
        if self.message.as_ref().is_some_and(old) {
            self.message = None;
        }
        let action = self.action_of(key);
        if self.settings.is_some() {
            // A field for a shortcut wants the key itself.
            let leaves = matches!(action.as_deref(), Some("settings" | "close")) && !self.typing;
            if leaves {
                self.settings = None;
            }
            return leaves;
        }
        let in_terminal = self.focus == Focus::Panel && !self.typing && self.shell.is_some();
        if let Some(action) = action {
            let blocked = match (self.typing, in_terminal) {
                (true, _) => IN_FIELD.contains(&action.as_str()),
                (_, true) => !IN_TERMINAL.contains(&action.as_str()),
                _ => false,
            };
            let in_tree =
                self.focus == Focus::Side && !self.typing && self.state.side == Side::Files;
            if !(blocked || in_tree && ["copy", "cut", "paste"].contains(&action.as_str())) {
                self.act(&action, win);
                return true;
            }
        }
        if self.typing {
            return false;
        }
        let extra = self
            .extra_commands()
            .into_iter()
            .find(|(extension, command)| {
                let keys = &self.extensions[*extension].command[*command].keys;
                !keys.is_empty() && (*keys == key.shortcut || Some(keys) == by_place(key).as_ref())
            });
        if let Some(extra) = extra.filter(|_| !in_terminal) {
            self.run_extra(extra);
            return true;
        }
        match self.focus {
            Focus::Panel => {
                let Some(shell) = self.shell() else {
                    return key.key == Some(Key::Escape) && self.back_to_text();
                };
                match key.shortcut.as_str() {
                    "Ctrl+Shift+C" => {
                        if let Some(text) = shell.terminal.selected_text() {
                            win.copy_text(text);
                        }
                    }
                    "Ctrl+Shift+V" => win.paste(),
                    "Shift+Page_Up" => shell.terminal.scroll_page(true),
                    "Shift+Page_Down" => shell.terminal.scroll_page(false),
                    _ if shell.terminal.ended().is_some() => {
                        if matches!(key.key, Some(Key::Enter | Key::Escape)) {
                            return self.back_to_text();
                        }
                        return false;
                    }
                    _ => return shell.terminal.key(key),
                }
                true
            }
            Focus::Side if self.state.side == Side::Files => self.tree_key(key),
            Focus::Side => key.key == Some(Key::Escape) && self.back_to_text(),
            Focus::Editor => self.editor_key(key, win),
        }
    }

    /// The cursor blinks for a while. Later, that would only cost power.
    pub fn blinks(&self) -> bool {
        let typed = self
            .documents
            .get(self.current)
            .and_then(|document| document.sight.typed);
        self.style.blink && typed.is_some_and(|typed| typed.elapsed() < Duration::from_secs(15))
    }
}

/// The places of a pattern, counted in characters.
fn places_of(document: &Document, pattern: &Regex) -> Vec<Range<usize>> {
    let text = document.buffer.text().to_string();
    let (mut bytes, mut chars) = (0, 0);
    let mut places = Vec::new();
    for part in pattern
        .find_iter(&text)
        .filter(|part| !part.is_empty())
        .take(100_000)
    {
        chars += text[bytes..part.start()].chars().count();
        let end = chars + part.as_str().chars().count();
        places.push(chars..end);
        chars = end;
        bytes = part.end();
    }
    places
}

fn parts_of(
    document: &Document,
    pattern: &Regex,
    with: &str,
    regex: bool,
) -> Vec<(Range<usize>, String)> {
    let text = document.buffer.text().to_string();
    let (mut bytes, mut chars) = (0, 0);
    let mut parts = Vec::new();
    for found in pattern.captures_iter(&text) {
        let part = found.get_match();
        if part.is_empty() {
            continue;
        }
        chars += text[bytes..part.start()].chars().count();
        let end = chars + part.as_str().chars().count();
        let mut new = String::new();
        match regex {
            true => found.expand(with, &mut new),
            false => new.push_str(with),
        }
        parts.push((chars..end, new));
        chars = end;
        bytes = part.end();
    }
    parts
}

/// `start` is in small letters.
fn starts_with(word: &str, start: &str) -> bool {
    let mut chars = word.chars().flat_map(char::to_lowercase);
    start.chars().all(|char| chars.next() == Some(char))
}

/// Opens a folder in the file manager.
fn start_for(path: &Path) {
    match Command::new("xdg-open").arg(path).spawn() {
        Ok(mut child) => drop(thread::spawn(move || child.wait())),
        Err(err) => eprintln!("xdg-open: {err}"),
    }
}

/// "~/a" for people, and back.
pub fn short(path: &Path) -> String {
    let home = env::home_dir().unwrap_or_default();
    let text = path.to_string_lossy();
    match text.strip_prefix(&*home.to_string_lossy()) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => text.into_owned(),
    }
}

pub fn long(text: &str) -> PathBuf {
    let home = env::home_dir().unwrap_or_default();
    match text.strip_prefix('~') {
        Some("") => home,
        Some(rest) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => home.join(text),
    }
}

/// The shortcut as it would be on an American keyboard, for keys that have other
/// characters elsewhere.
fn by_place(key: &KeyPress) -> Option<String> {
    let name = match key.code {
        12 => "minus",
        13 => "plus",
        26 => "bracketleft",
        27 => "bracketright",
        41 => "grave",
        43 => "backslash",
        51 => "comma",
        52 => "period",
        53 => "slash",
        _ => return None,
    };
    let held = [
        (key.ctrl, "Ctrl+"),
        (key.alt, "Alt+"),
        (key.logo, "Super+"),
        (key.shift, "Shift+"),
    ];
    let held: String = held
        .into_iter()
        .filter(|(held, _)| *held)
        .map(|(_, name)| name)
        .collect();
    // Without these, it is just a letter.
    (key.ctrl || key.alt).then(|| held + name)
}

fn editor_style(values: &Values, colors: &syntect::highlighting::Theme, larger: f32) -> Style {
    let look = values.look();
    let theme = Theme::new(&look);
    let color = |color: Option<syntect::highlighting::Color>| {
        color.map(|color| [color.r, color.g, color.b, 255])
    };
    let chosen = values.text("look.colors");
    let colors = &colors.settings;
    let text = color(colors.foreground).unwrap_or(theme.text);
    // The usual colors lie on the background of the window.
    let background = match chosen {
        "auto" | "" => theme.background,
        _ => color(colors.background).unwrap_or(theme.background),
    };
    Style {
        size: (values.number("look.font_size") + larger).clamp(5.0, 80.0),
        line_height: values.number("look.line_height").clamp(0.7, 3.0),
        numbers: values.on("look.numbers"),
        guides: values.on("look.guides"),
        current_line: values.on("look.current_line"),
        blink: values.on("look.blink"),
        wide_cursor: values.text("look.cursor") == "block",
        background,
        text,
        dim: with_opacity(text, 0.4),
        accent: theme.accent,
        selection: with_opacity(theme.accent, 0.28),
    }
}

fn shell_style(
    values: &Values,
    faces: std::rc::Rc<std::cell::RefCell<Faces>>,
    editor: &Style,
    larger: f32,
) -> terminal::Style {
    let dark = rusty_ui::theme::brightness(editor.background) < 0.5;
    let mut palette = Palette::new("auto", dark);
    palette.background = editor.background;
    palette.text = editor.text;
    terminal::Style {
        faces,
        size: (values.number("look.font_size") - 1.0 + larger).clamp(5.0, 80.0),
        line_height: 1.1,
        palette,
        opacity: 1.0,
        padding: 8.0,
        cursor: match editor.wide_cursor {
            true => terminal::Cursor::Block,
            false => terminal::Cursor::Line,
        },
        blink: editor.blink,
        bold_is_bright: false,
        copy_selected: false,
        wheel_lines: 3.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_for_people() {
        let home = env::home_dir().unwrap();
        assert_eq!(short(&home.join("a/b")), "~/a/b");
        assert_eq!(long("~/a/b"), home.join("a/b"));
        assert_eq!(long("/a"), PathBuf::from("/a"));
        assert_eq!(long("a"), home.join("a"));
    }

    #[test]
    fn replacing_with_patterns() {
        let usual = Indent {
            tabs: false,
            width: 4,
        };
        let mut document = Document::empty(1, usual);
        document.buffer.insert("žába 12, žába 34");
        let pattern = Regex::new(r"(\w+) (\d)").unwrap();
        assert_eq!(places_of(&document, &pattern), [0..6, 9..15]);
        let parts = parts_of(&document, &pattern, "$2-$1", true);
        document.buffer.replace_parts(parts);
        assert_eq!(document.buffer.text().to_string(), "1-žába2, 3-žába4");
        assert!(starts_with("Žába", "žá") && !starts_with("ž", "žá"));
    }
}
