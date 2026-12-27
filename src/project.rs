// SPDX-License-Identifier: GPL-3.0-only

//! The open folder: its files, searching in them, and what git knows.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use ignore::{WalkBuilder, WalkState};
use regex::Regex;
use rusty_ui::{files, lang::t};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub path: PathBuf,
    pub name: String,
    pub depth: usize,
    pub folder: bool,
    pub open: bool,
}

/// The files on the left.
#[derive(Default)]
pub struct Tree {
    pub root: PathBuf,
    open: BTreeSet<PathBuf>,
    pub rows: Vec<Row>,
}

impl Tree {
    pub fn new(root: PathBuf, hidden: bool) -> Self {
        let mut tree = Tree {
            root,
            ..Default::default()
        };
        tree.read(hidden);
        tree
    }

    pub fn read(&mut self, hidden: bool) {
        let mut rows = Vec::new();
        self.read_folder(&self.root, 0, hidden, &mut rows);
        self.rows = rows;
    }

    fn read_folder(&self, folder: &Path, depth: usize, hidden: bool, rows: &mut Vec<Row>) {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        let mut entries: Vec<(bool, String, PathBuf)> = entries
            .map(|entry| {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                (path.is_dir(), name, path)
            })
            .filter(|(_, name, _)| name != ".git" && (hidden || !name.starts_with('.')))
            .collect();
        entries.sort_by_cached_key(|(folder, name, _)| (!folder, name.to_lowercase()));
        for (folder, name, path) in entries {
            let open = folder && self.open.contains(&path);
            rows.push(Row {
                path: path.clone(),
                name,
                depth,
                folder,
                open,
            });
            if open && depth < 40 {
                self.read_folder(&path, depth + 1, hidden, rows);
            }
        }
    }

    pub fn toggle(&mut self, path: &Path, hidden: bool) {
        if !self.open.remove(path) {
            self.open.insert(path.into());
        }
        self.read(hidden);
    }

    /// Opens all folders above a file, and returns its line.
    pub fn show(&mut self, path: &Path, hidden: bool) -> Option<usize> {
        let find = |tree: &Self| tree.rows.iter().position(|row| row.path == path);
        if let Some(index) = find(self) {
            return Some(index);
        }
        let inside = |folder: &&Path| folder.starts_with(&self.root) && **folder != self.root;
        let above: Vec<PathBuf> = (path.ancestors().skip(1))
            .take_while(inside)
            .map(Path::to_path_buf)
            .collect();
        if above.is_empty() {
            return None;
        }
        self.open.extend(above);
        self.read(hidden);
        find(self)
    }
}

/// All files of a project, without what git ignores.
fn walk(root: &Path, hidden: bool) -> WalkBuilder {
    let mut walk = WalkBuilder::new(root);
    walk.hidden(!hidden)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git");
    walk
}

/// The paths of all files, seen from the root.
pub fn all_files(root: &Path, hidden: bool) -> Vec<String> {
    let mut all: Vec<String> = walk(root, hidden)
        .build()
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .take(200_000)
        .filter_map(|entry| {
            let path = entry.path().strip_prefix(root).ok()?;
            Some(path.to_string_lossy().into_owned())
        })
        .collect();
    all.sort();
    all
}

/// How well a text fits to typed letters. All of them have to be in it, in the
/// same order. `None` if it doesn't fit.
pub fn fits(text: &str, typed: &str) -> Option<i32> {
    let mut score = 0;
    let name = text.rfind('/').map_or(0, |at| at + 1);
    let mut chars = text.char_indices();
    let mut last: Option<usize> = None;
    let mut before = '/';
    for wanted in typed.chars().filter(|char| !char.is_whitespace()) {
        let wanted = wanted.to_lowercase().next()?;
        loop {
            let (at, char) = chars.next()?;
            let start = matches!(before, '/' | '_' | '-' | '.' | ' ')
                || (before.is_lowercase() && char.is_uppercase());
            before = char;
            if char.to_lowercase().next() != Some(wanted) {
                continue;
            }
            score += 1;
            if at > 0 && last == Some(at - 1) {
                score += 6;
            }
            if start {
                score += 5;
            }
            if at >= name {
                score += 3;
            }
            last = Some(at + char.len_utf8() - 1);
            break;
        }
    }
    // The name itself is worth more than letters all over the path.
    let plain = text[name..].to_lowercase();
    let typed = typed.to_lowercase();
    if !typed.is_empty() && plain.starts_with(&typed) {
        score += 40;
    } else if !typed.is_empty() && plain.contains(&typed) {
        score += 20;
    }
    Some(score * 100 - text.chars().count().min(99) as i32)
}

/// The best ones of a list.
pub fn best<'a>(
    all: impl Iterator<Item = &'a str>,
    typed: &str,
    most: usize,
) -> Vec<(usize, &'a str)> {
    let mut found: Vec<(i32, usize, &str)> = (all.enumerate())
        .filter_map(|(index, text)| Some((fits(text, typed)?, index, text)))
        .collect();
    found.sort_by_key(|(score, index, _)| (-score, *index));
    found.truncate(most);
    found
        .into_iter()
        .map(|(_, index, text)| (index, text))
        .collect()
}

/// A place where the text was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    /// From 0.
    pub line: usize,
    /// Counted in characters.
    pub from: usize,
    pub to: usize,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    pub text: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

impl Wanted {
    pub fn pattern(&self) -> Result<Regex, String> {
        let mut text = match self.regex {
            true => self.text.clone(),
            false => regex::escape(&self.text),
        };
        if self.word {
            text = format!(r"\b(?:{text})\b");
        }
        regex::RegexBuilder::new(&text)
            .case_insensitive(!self.case)
            .multi_line(true)
            .size_limit(20_000_000)
            .build()
            .map_err(|err| {
                let text = err.to_string();
                text.lines().last().unwrap_or("").to_string()
            })
    }
}

pub const MOST_FOUND: usize = 5000;

/// Searches in all files. `found` gets the places of one file at a time.
pub fn search(
    root: &Path,
    pattern: &Regex,
    hidden: bool,
    stop: &AtomicBool,
    found: impl Fn(Vec<Found>) + Send + Sync,
) {
    let count = AtomicUsize::new(0);
    walk(root, hidden).build_parallel().run(|| {
        Box::new(|entry| {
            if stop.load(Ordering::Relaxed) || count.load(Ordering::Relaxed) > MOST_FOUND {
                return WalkState::Quit;
            }
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            let small = |entry: &ignore::DirEntry| {
                entry.metadata().is_ok_and(|about| about.len() < 20_000_000)
            };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) || !small(&entry) {
                return WalkState::Continue;
            }
            let Ok(bytes) = fs::read(entry.path()) else {
                return WalkState::Continue;
            };
            if is_binary(&bytes) {
                return WalkState::Continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            // Most files don't have it at all, which is faster to find out.
            if !pattern.is_match(&text) {
                return WalkState::Continue;
            }
            let here = in_text(entry.path(), &text, pattern);
            count.fetch_add(here.len(), Ordering::Relaxed);
            if !here.is_empty() {
                found(here);
            }
            WalkState::Continue
        })
    });
}

fn in_text(path: &Path, text: &str, pattern: &Regex) -> Vec<Found> {
    let mut all = Vec::new();
    for (line, text) in text.lines().enumerate() {
        for part in pattern.find_iter(text) {
            if part.is_empty() || all.len() > MOST_FOUND {
                continue;
            }
            let from = text[..part.start()].chars().count();
            // Only what is around it, as some lines are endless.
            let skip = from.saturating_sub(60);
            all.push(Found {
                path: path.into(),
                line,
                from,
                to: from + part.as_str().chars().count(),
                text: text
                    .chars()
                    .skip(if skip < 60 { 0 } else { skip })
                    .take(300)
                    .collect(),
            });
        }
    }
    all
}

pub fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

/// Replaces the text in files that aren't open. Returns how many places.
pub fn replace_in(path: &Path, pattern: &Regex, with: &str, regex: bool) -> io::Result<usize> {
    let text = fs::read_to_string(path)?;
    let count = pattern
        .find_iter(&text)
        .filter(|part| !part.is_empty())
        .count();
    let new = match regex {
        true => pattern.replace_all(&text, with),
        false => pattern.replace_all(&text, regex::NoExpand(with)),
    };
    if count > 0 {
        fs::write(path, new.as_bytes())?;
    }
    Ok(count)
}

// Git

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    Added,
    Changed,
    /// Something is missing below this line.
    Removed,
}

/// The branch, without starting git.
pub fn branch(folder: &Path) -> Option<String> {
    let git = folder
        .ancestors()
        .map(|folder| folder.join(".git"))
        .find(|git| git.exists())?;
    let git = match git.is_file() {
        // A second worktree has only a note.
        true => {
            let text = fs::read_to_string(&git).ok()?;
            let path = text.strip_prefix("gitdir:")?.trim().to_string();
            git.parent()?.join(path)
        }
        false => git,
    };
    let head = fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    Some(match head.strip_prefix("ref: refs/heads/") {
        Some(name) => name.into(),
        None => head.chars().take(8).collect(),
    })
}

fn git(folder: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        // Without this, it could write into the repository.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["--no-pager", "-c", "core.quotePath=false"])
        .args(args)
        .current_dir(folder)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let fine = output.status.success();
    fine.then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Which lines are different from the last commit.
pub fn marks(file: &Path) -> BTreeMap<usize, Mark> {
    let (Some(folder), Some(name)) = (file.parent(), file.file_name()) else {
        return BTreeMap::new();
    };
    let name = format!("./{}", name.to_string_lossy());
    let args = [
        "diff",
        "--no-ext-diff",
        "--no-color",
        "-U0",
        "HEAD",
        "--",
        &name,
    ];
    git(folder, &args).map_or_else(BTreeMap::new, |diff| read_marks(&diff))
}

/// From lines such as "@@ -3,2 +5 @@".
fn read_marks(diff: &str) -> BTreeMap<usize, Mark> {
    let mut marks = BTreeMap::new();
    for line in diff.lines().filter_map(|line| line.strip_prefix("@@ -")) {
        let mut parts = line.split(' ');
        let mut numbers = || {
            let part = parts.next()?.trim_start_matches('+');
            let (start, count) = part.split_once(',').unwrap_or((part, "1"));
            Some((start.parse::<usize>().ok()?, count.parse::<usize>().ok()?))
        };
        let (Some((_, old)), Some((start, new))) = (numbers(), numbers()) else {
            continue;
        };
        if new == 0 {
            marks.insert(start.saturating_sub(1), Mark::Removed);
        }
        for index in 0..new {
            let mark = if index < old {
                Mark::Changed
            } else {
                Mark::Added
            };
            marks.insert(start - 1 + index, mark);
        }
    }
    marks
}

/// Files that are different from the last commit, and new ones.
pub fn changed_files(root: &Path) -> BTreeMap<PathBuf, Mark> {
    let text = git(root, &["status", "--porcelain", "-z", "--no-renames"]);
    let top = git(root, &["rev-parse", "--show-toplevel"]);
    let (Some(text), Some(top)) = (text, top) else {
        return BTreeMap::new();
    };
    let top = PathBuf::from(top.trim_end_matches('\n'));
    let files = text
        .split('\0')
        .filter(|line| line.len() > 3 && line.is_char_boundary(3));
    let marks = files.map(|line| {
        let mark = match line.contains('?') || line.starts_with('A') {
            true => Mark::Added,
            false => Mark::Changed,
        };
        (top.join(line[3..].trim_end_matches('/')), mark)
    });
    marks.collect()
}

// Changing files

/// Moves it to the trash, where a file manager can bring it back.
pub fn trash(path: &Path) -> io::Result<()> {
    let home = files::data_home().join("Trash");
    fs::create_dir_all(&home)?;
    let device = |path: &Path| path.symlink_metadata().map(|about| about.dev()).ok();
    let disk = path.parent().and_then(device);
    if device(&home) == disk {
        return trash_in(path, &home);
    }
    // Every disk has its own trash, so that nothing has to be copied.
    let top = (path.ancestors().skip(1))
        .take_while(|folder| device(folder) == disk)
        .last()
        .unwrap_or(Path::new("/"));
    let user = home.metadata()?.uid();
    trash_in(path, &top.join(format!(".Trash-{user}")))
}

fn trash_in(path: &Path, trash: &Path) -> io::Result<()> {
    if trash.starts_with(path) {
        return Err(io::Error::other(t(
            "The trash is in this folder",
            "Koš je v této složce",
        )));
    }
    let (kept, notes) = (trash.join("files"), trash.join("info"));
    fs::create_dir_all(&kept)?;
    fs::create_dir_all(&notes)?;
    let date = Command::new("date").arg("+%Y-%m-%dT%H:%M:%S").output()?;
    let date = String::from_utf8_lossy(&date.stdout).trim().to_string();
    let note = format!(
        "[Trash Info]\nPath={}\nDeletionDate={date}\n",
        files::escaped(path)
    );
    let name = path.file_name().unwrap_or_default();
    for number in 1.. {
        let mut name = name.to_os_string();
        if number > 1 {
            name.push(format!(".{number}"));
        }
        let mut info = OsString::from(&name);
        info.push(".trashinfo");
        let info = notes.join(info);
        let to = kept.join(&name);
        if to.symlink_metadata().is_ok() {
            continue;
        }
        let mut file = match fs::File::create_new(&info) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        let moved =
            io::Write::write_all(&mut file, note.as_bytes()).and_then(|_| fs::rename(path, &to));
        if moved.is_err() {
            let _ = fs::remove_file(&info);
        }
        return moved;
    }
    Ok(())
}

/// Searches until it is dropped.
pub struct Stop(pub Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

// Places in a file

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub line: usize,
}

const DEFINES: &str = r"fn|func|function|def|class|struct|enum|trait|impl|interface|type|module|namespace|record|object|protocol|macro_rules!|proc|sub|procedure|package|contract|union|defmodule|defp|defn";

/// Functions, classes, headings and such, found by how they usually look.
pub fn symbols<'a>(
    lines: impl Iterator<Item = std::borrow::Cow<'a, str>>,
    markdown: bool,
) -> Vec<Symbol> {
    let words = Regex::new(&format!(
        r"^\s*(?:(?:pub(?:\([^)]*\))?|export|default|async|unsafe|const|static|public|private|protected|internal|abstract|final|sealed|partial|override|virtual|inline|extern(?:\s+.C.)?|open|data|suspend|local|case)\s+)*({DEFINES})\s+(?:\([^)]*\)\s*)?([^\s(){{}}=;,]+[^(){{}}=;,]*)"
    ))
    .expect("this pattern is tested");
    // "int main(int argc, char **argv) {" and "render() {"
    let plain = Regex::new(r"^\s*(?:[\w:<>,*&\[\]~]+\s+)*[*&]*([\w:~]+)\s*\([^;]*(?:\{|,|\))?\s*$")
        .expect("this pattern is tested");
    let not = [
        "if", "for", "while", "switch", "return", "catch", "match", "else", "sizeof", "with",
        "elif", "when", "until", "print", "assert", "loop", "do", "await", "throw", "new", "and",
        "or", "not",
    ];
    let mut all = Vec::new();
    for (line, text) in lines.enumerate() {
        if text.len() > 400 {
            continue;
        }
        let mut add = |name: &str, kind: &str| {
            all.push(Symbol {
                name: name.trim_end().trim_end_matches(':').into(),
                kind: kind.into(),
                line,
            })
        };
        if markdown {
            let level = text.len() - text.trim_start_matches('#').len();
            if (1..=6).contains(&level) && text[level..].starts_with(' ') {
                add(
                    &format!("{}{}", "  ".repeat(level - 1), &text[level + 1..]),
                    "#",
                );
            }
            continue;
        }
        if let Some(parts) = words.captures(&text) {
            add(&parts[2], &parts[1]);
        } else if text.trim_end().ends_with('{')
            && let Some(parts) = plain.captures(text.trim_end().trim_end_matches('{'))
            && !not.contains(&&parts[1])
            && !text.contains('=')
            && !not
                .iter()
                .any(|word| text.trim_start().starts_with(&format!("{word} ")))
        {
            add(&parts[1], "fn");
        }
    }
    all
}

/// A pattern for the line where something with this name is made.
pub fn definition(name: &str) -> Wanted {
    let name = regex::escape(name);
    Wanted {
        text: format!(
            r"\b(?:{DEFINES}|const|let|var|val|static|mod|#define)\s+(?:mut\s+|\([^)]*\)\s*)?{name}\b|^[\w:<>*&]+(?:\s+[\w:<>*&]+)*\s+[*&]*{name}\s*\([^;]*$"
        ),
        case: true,
        word: false,
        regex: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("rcode-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("src/deep")).unwrap();
        fs::write(
            folder.join("src/deep/Main.rs"),
            "fn main() {}\n// čau main\n",
        )
        .unwrap();
        fs::write(folder.join("read.txt"), "nothing\n").unwrap();
        fs::write(folder.join("binary"), b"main\0").unwrap();
        fs::write(folder.join(".gitignore"), "target\n").unwrap();
        fs::create_dir(folder.join("target")).unwrap();
        fs::write(folder.join("target/x.rs"), "main").unwrap();
        folder
    }

    #[test]
    fn tree() {
        let root = folder("tree");
        let mut tree = Tree::new(root.clone(), false);
        let names = |tree: &Tree| {
            tree.rows
                .iter()
                .map(|row| row.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&tree), ["src", "target", "binary", "read.txt"]);
        assert_eq!(tree.show(&root.join("src/deep/Main.rs"), false), Some(2));
        tree.toggle(&root.join("src"), false);
        assert_eq!(tree.rows.len(), 4);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn searching() {
        let root = folder("search");
        assert_eq!(
            all_files(&root, false),
            ["binary", "read.txt", "src/deep/Main.rs"]
        );
        let all = Mutex::new(Vec::new());
        let wanted = Wanted {
            text: "MAIN".into(),
            ..Default::default()
        };
        let pattern = wanted.pattern().unwrap();
        search(&root, &pattern, false, &AtomicBool::new(false), |found| {
            all.lock().unwrap().extend(found);
        });
        let all = all.into_inner().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!((all[1].line, all[1].from, all[1].to), (1, 7, 11));
        let file = root.join("src/deep/Main.rs");
        assert_eq!(replace_in(&file, &pattern, "$1", false).unwrap(), 2);
        assert_eq!(fs::read_to_string(file).unwrap(), "fn $1() {}\n// čau $1\n");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fuzzy() {
        let all = [
            "src/app.rs",
            "src/apple/other.rs",
            "map/person.rs",
            "README",
        ];
        let best = |typed| {
            best(all.into_iter(), typed, 9)
                .into_iter()
                .map(|(_, text)| text)
                .collect::<Vec<_>>()
        };
        assert_eq!(best("app")[0], "src/app.rs");
        assert_eq!(best("read"), ["README"]);
        assert_eq!(best("aoth"), ["src/apple/other.rs"]);
        assert_eq!(best("").len(), 4);
        assert!(best("xyz").is_empty());
        assert!(fits("čaj/řeka", "řek").is_some());
    }

    #[test]
    fn git_marks() {
        let diff = "--- a\n+++ b\n@@ -1 +1,3 @@ fn\n-a\n+b\n@@ -9,2 +11,0 @@\n";
        let marks: Vec<_> = read_marks(diff).into_iter().collect();
        assert_eq!(
            marks,
            [
                (0, Mark::Changed),
                (1, Mark::Added),
                (2, Mark::Added),
                (10, Mark::Removed)
            ]
        );
    }

    #[test]
    fn finds_symbols() {
        let text = "pub(crate) async fn run<T>(x: T) {\nimpl Display for X {\nint main(void) {\n  if (a) {\n\
                    class Dog(Animal):\n    def bark(self):\nexport default function go() {\n  render() {\n\
                    func (a *App) Start() {\nx = call(1) {\nlet x = 5;\n} else if (x) {\n";
        let lines = || text.lines().map(Into::into);
        let names: Vec<String> = symbols(lines(), false)
            .into_iter()
            .map(|one| one.name)
            .collect();
        assert_eq!(
            names,
            [
                "run<T>",
                "Display for X",
                "main",
                "Dog",
                "bark",
                "go",
                "render",
                "Start"
            ]
        );
        let titles = symbols("# A\ntext\n## B".lines().map(Into::into), true);
        assert_eq!((titles[1].name.as_str(), titles[1].line), ("  B", 2));
        let pattern = definition("main").pattern().unwrap();
        assert!(pattern.is_match("fn main() {") && pattern.is_match("static int main(int a,"));
        assert!(!pattern.is_match("  x = main(5);"));
    }

    #[test]
    fn trash_keeps_everything() {
        let root = folder("trash");
        let trash = root.join("bin");
        for _ in 0..2 {
            fs::write(root.join("a b"), "x").unwrap();
            trash_in(&root.join("a b"), &trash).unwrap();
        }
        assert!(trash.join("files/a b").is_file() && trash.join("files/a b.2").is_file());
        let note = fs::read_to_string(trash.join("info/a b.2.trashinfo")).unwrap();
        assert!(note.contains("a%20b\n"));
        assert!(trash_in(&root, &trash).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
