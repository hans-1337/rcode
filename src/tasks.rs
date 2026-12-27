// SPDX-License-Identifier: GPL-3.0-only

//! Building and starting: which command does it, and what went wrong.

use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::LazyLock,
};

use regex::Regex;

use crate::languages::{Language, Languages};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Build,
    Run,
    Test,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub name: String,
    pub command: String,
    pub folder: PathBuf,
}

/// What builds or starts this file: its project, or else its language.
pub fn find(
    languages: &Languages,
    language: Option<&Language>,
    file: Option<&Path>,
    root: Option<&Path>,
    step: Step,
) -> Option<Task> {
    let start = file.and_then(Path::parent).or(root)?;
    if let Some((project, folder)) = languages.project_of(start) {
        let command = match step {
            Step::Build => &project.build,
            Step::Run => &project.run,
            Step::Test => &project.test,
        };
        let ours = |language: &Language| project.languages.contains(&language.name);
        let alone = language.is_some_and(|language| !ours(language) && !language.run.is_empty());
        if !command.is_empty() && !alone {
            return Some(Task {
                name: project.name.clone(),
                command: command.clone(),
                folder,
            });
        }
    }
    let (language, file) = (language?, file?);
    let command = match step {
        // Some languages can only be started.
        Step::Build if language.build.is_empty() => &language.run,
        Step::Build => &language.build,
        Step::Run => &language.run,
        Step::Test => &language.test,
    };
    if command.is_empty() {
        return None;
    }
    Some(Task {
        name: language.name.clone(),
        command: fill(command, file),
        folder: start.into(),
    })
}

/// Puts the file into "{file}" and so on.
pub fn fill(command: &str, file: &Path) -> String {
    if command.contains("{out}")
        && let Some(folder) = out(file).parent()
        && let Err(err) = fs::create_dir_all(folder)
    {
        eprintln!("{}: {err}", folder.display());
    }
    let name = file.file_stem().unwrap_or_default().to_string_lossy();
    let folder = file.parent().unwrap_or(Path::new("/"));
    command
        .replace("{file}", &quoted(&file.to_string_lossy()))
        .replace("{folder}", &quoted(&folder.to_string_lossy()))
        .replace("{name}", &quoted(&name))
        .replace("{out}", &quoted(&out(file).to_string_lossy()))
}

/// For the shell. Leaves simple names readable.
pub fn quoted(text: &str) -> String {
    let simple = |char: char| char.is_ascii_alphanumeric() || "/._-+,:@%=".contains(char);
    match !text.is_empty() && text.chars().all(simple) && !text.starts_with('-') {
        true => text.into(),
        false => format!("'{}'", text.replace('\'', r"'\''")),
    }
}

/// A place for the finished program, so that it doesn't lie next to the file.
fn out(file: &Path) -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    let cache = cache.filter(|path| path.is_absolute());
    let cache = cache.or_else(|| Some(std::env::home_dir()?.join(".cache")));
    let mut hash = DefaultHasher::new();
    file.hash(&mut hash);
    let name = file.file_stem().unwrap_or_default();
    (cache.unwrap_or_else(std::env::temp_dir))
        .join("rcode/out")
        .join(format!("{:08x}", hash.finish() as u32))
        .join(name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub path: PathBuf,
    /// Both from 0.
    pub line: usize,
    pub column: usize,
    pub text: String,
    pub error: bool,
}

static ESCAPES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b(?:\[[0-9;?]*[A-Za-z]|\][^\x07]*\x07)").expect("tested"));
/// "main.c:3:5: error: what" and "main.go:3: what"
static USUAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:\[?(?i:error|warning)\]?:?\s+)?((?:\.{0,2}/)?[^\s:()'\x22]+[^:()'\x22]*?):(\d+)(?::(\d+))?(?:-\d+(?::\d+)?)?:?\s*(.*)$").expect("tested")
});
/// "main.ts(3,5): error TS1: what"
static ROUND: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*([^\s:()]+)\((\d+)(?:,(\d+))?\)\s*:?\s*(.*)$").expect("tested")
});
/// "  --> src/main.rs:3:5"
static ARROW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:-->|╭▸|╭─\[|┌─)\s*(.+?):(\d+):(\d+)").expect("tested"));
/// "  File "a.py", line 3"
static PYTHON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s*File "(.+?)", line (\d+)"#).expect("tested"));
/// "PHP Parse error: what in /a/b.php on line 3"
static SENTENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*) (?:in|at) (\S+),? (?:on )?line (\d+)\.?").expect("tested"));

/// Finds places in files in what a compiler said.
pub fn problems(output: &str, folder: &Path) -> Vec<Problem> {
    let mut all: Vec<Problem> = Vec::new();
    // Rust and Python say what is wrong before or after the place.
    let mut title = String::new();
    let mut python = false;
    for line in output.lines() {
        let line = ESCAPES.replace_all(line, "");
        let line = line.trim_end();
        let number = |text: Option<regex::Match>| {
            let number = text.and_then(|text| text.as_str().parse::<usize>().ok());
            number.unwrap_or(1).saturating_sub(1)
        };
        let mut add = |path: &str, line: usize, column: usize, text: &str| {
            let path = folder.join(path);
            let lower = text.to_lowercase();
            let hint = lower.starts_with("note") || lower.starts_with("help");
            // "10:20:30" looks like a place, too.
            if hint || !path.is_file() {
                return false;
            }
            let problem = Problem {
                path,
                line,
                column,
                text: text.trim().into(),
                error: !lower.trim_start().starts_with("warning"),
            };
            if !all.contains(&problem) {
                all.push(problem);
            }
            true
        };
        if let Some(parts) = ARROW.captures(line) {
            // A second place of the same problem has no title.
            if !title.is_empty() {
                add(
                    &parts[1],
                    number(parts.get(2)),
                    number(parts.get(3)),
                    &title,
                );
                title.clear();
            }
            continue;
        }
        if let Some(parts) = PYTHON.captures(line) {
            add(&parts[1], number(parts.get(2)), 0, "Python");
            python = true;
            continue;
        }
        if python && !line.starts_with(' ') && !line.is_empty() {
            python = false;
            // The last place is where it happened, the others lead there.
            if let Some(last) = all.last().cloned() {
                all.retain(|problem| problem.text != "Python");
                all.push(Problem {
                    text: line.into(),
                    ..last
                });
            }
            continue;
        }
        let place = USUAL.captures(line).or_else(|| ROUND.captures(line));
        if let Some(parts) = place
            && add(
                &parts[1],
                number(parts.get(2)),
                number(parts.get(3)),
                &parts[4],
            )
        {
            title.clear();
            continue;
        }
        if let Some(parts) = SENTENCE.captures(line) {
            add(&parts[2], number(parts.get(3)), 0, &parts[1]);
        }
        if line.starts_with("error") || line.starts_with("warning") {
            title = line.into();
        } else if line.starts_with("note") || line.starts_with("help") {
            title.clear();
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_compilers_say() {
        let folder = std::env::temp_dir().join(format!("rcode-tasks-{}", std::process::id()));
        fs::create_dir_all(folder.join("src")).unwrap();
        for name in ["src/main.rs", "a.c", "b.go", "c.ts", "d.py", "e.php"] {
            fs::write(folder.join(name), "").unwrap();
        }
        let find = |text: &str| {
            let all = problems(text, &folder).into_iter();
            let name = |path: PathBuf| path.file_name().unwrap().to_string_lossy().into_owned();
            all.map(|one| (name(one.path), one.line, one.column, one.text, one.error))
                .collect::<Vec<_>>()
        };
        let one = |name: &str, line, column, text: &str, error| {
            vec![(name.to_string(), line, column, text.to_string(), error)]
        };
        let rust = "\x1b[1mwarning\x1b[0m: unused variable\n  --> src/main.rs:3:5\n   |\nnote: x\n  --> src/main.rs:9:9\n";
        assert_eq!(
            find(rust),
            one("main.rs", 2, 4, "warning: unused variable", false)
        );
        assert_eq!(
            find("In file x\na.c:7:2: error: expected ';'\n    7 | x\na.c:7:2: note: here"),
            one("a.c", 6, 1, "error: expected ';'", true)
        );
        assert_eq!(
            find("./b.go:4: undefined: x"),
            one("b.go", 3, 0, "undefined: x", true)
        );
        assert_eq!(
            find("c.ts(2,9): error TS2322: Type"),
            one("c.ts", 1, 8, "error TS2322: Type", true)
        );
        let python = "Traceback (most recent call last):\n  File \"a.c\", line 9, in <module>\n    f()\n  File \"d.py\", line 2, in f\n    x\nNameError: name 'x'\n";
        assert_eq!(find(python), one("d.py", 1, 0, "NameError: name 'x'", true));
        assert_eq!(
            find("PHP Parse error: oops in e.php on line 5"),
            one("e.php", 4, 0, "PHP Parse error: oops", true)
        );
        assert!(find("12:30:45 hello\nnothing:3:4: x\nDone.").is_empty());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn commands() {
        let languages = Languages::new();
        let task = |file: &str, step| {
            let file = Path::new(file);
            let language = languages.of_file(file, "");
            find(&languages, language, Some(file), None, step).map(|task| task.command)
        };
        assert_eq!(task("/x y/a.py", Step::Run).unwrap(), "python3 '/x y/a.py'");
        assert_eq!(task("/x/a.txt", Step::Run), None);
        assert_eq!(task("/x/a.py", Step::Test), None);
        assert_eq!(quoted("it's"), r"'it'\''s'");
        // This is a project itself.
        let here = concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs");
        assert_eq!(task(here, Step::Test).unwrap(), "cargo test");
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/x.py");
        assert!(task(script, Step::Run).unwrap().starts_with("python3 "));
    }
}
