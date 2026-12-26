//! The examples on the pages in `docs/learn`, run as a reader would run them.
//!
//! Each page gets a folder of its own, and its code blocks are taken in order:
//!
//! - A `gcsl` block with a `title` is a file of that name. The page's later blocks can use it.
//! - A `gcsl` block without one is a program that stands alone. It must run without an error or a
//!   warning, unless the block after it says otherwise.
//! - A block of another language with a `title` is a file too.
//! - A block marked `result`, straight after either sort of `gcsl` block, is what running it prints, a
//!   report of an error included.
//! - A comment after an expression, two spaces or more to its right, is the expression's value.
//! - A `console` block's `gcsl2` commands are run in the page's folder, and must print what it shows.
//!
//! A block marked `invalid` must be refused before it runs. One marked `fails` must get past checking
//! and fail when it runs, and the report of its error must be shown. One marked `no_run` is only
//! checked, and one marked `ignore` is left alone, as is one that shows part of a file: those are from
//! the examples of the `gcsl2` crate, which are tested too.

#![cfg(unix)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The name of the file that a block without a title is run from.
const ALONE: &str = "example.gcsls";

struct Block {
    line: usize,
    lang: String,
    words: String,
    title: Option<String>,
    code: String,
    /// Whether only blank lines are between this block and the one before it.
    joined: bool,
}

impl Block {
    fn says(&self, word: &str) -> bool {
        self.words.split_whitespace().any(|w| w == word)
    }
}

fn blocks(page: &str) -> Vec<Block> {
    let mut found: Vec<Block> = Vec::new();
    let mut open: Option<(String, Block)> = None;
    let mut joined = false;
    for (index, line) in page.lines().enumerate() {
        if let Some((fence, mut block)) = open.take() {
            if line.trim() == fence {
                found.push(block);
                joined = true;
            } else {
                block.code.push_str(line);
                block.code.push('\n');
                open = Some((fence, block));
            }
            continue;
        }
        let ticks = line.len() - line.trim_start_matches('`').len();
        if ticks < 3 {
            joined &= line.trim().is_empty();
            continue;
        }
        let info = &line[ticks..];
        let (lang, words) = info.split_once(' ').unwrap_or((info, ""));
        let title = words
            .split_once("title=\"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(title, _)| title.to_owned());
        let block = Block {
            line: index + 1,
            lang: lang.to_owned(),
            words: words.to_owned(),
            title,
            code: String::new(),
            joined,
        };
        open = Some(("`".repeat(ticks), block));
    }
    found
}

struct Ran {
    ok: bool,
    /// Everything it printed, in the order that a terminal shows it.
    text: String,
    warned: bool,
}

fn run(dir: &Path, command: &str) -> Ran {
    let bin = Path::new(env!("CARGO_BIN_EXE_gcsl2")).parent().unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let output = Command::new("sh")
        .args(["-c", &format!("exec 2>&1; {command}")])
        .current_dir(dir)
        .env("PATH", path)
        .env("NO_COLOR", "1")
        .output()
        .expect("sh runs");
    let text = tidy(&String::from_utf8(output.stdout).unwrap());
    Ran {
        ok: output.status.success(),
        warned: text.lines().any(|line| line.starts_with("warning: ")),
        text,
    }
}

/// The text without spaces at the ends of lines, or blank lines at its own.
fn tidy(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    lines.join("\n").trim_matches('\n').to_owned()
}

/// An expression and the value written after it.
fn noted(line: &str) -> Option<(&str, &str)> {
    let (code, value) = line.rsplit_once("  # ")?;
    let starts_a_line = !line.starts_with([' ', '}', '#']);
    (starts_a_line && !code.trim().is_empty()).then_some((code.trim_end(), value.trim()))
}

/// What is wrong with a page's examples.
fn check(page: &Path, dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(page).unwrap();
    let blocks = blocks(&text);
    let mut wrong = Vec::new();
    let mut say = |line: usize, what: String| {
        wrong.push(format!("{}:{line}: {what}", page.display()));
    };
    for (index, block) in blocks.iter().enumerate() {
        if block.says("ignore") || block.says("result") || block.words.contains("file=\"") {
            continue;
        }
        if block.lang == "console" {
            for (command, shown) in commands(&block.code) {
                if !command.contains("gcsl2 ") || command.starts_with("cargo") {
                    continue;
                }
                let ran = run(dir, &command);
                if ran.text != tidy(&shown) {
                    say(block.line, format!("`{command}` prints\n{}", ran.text));
                }
            }
            continue;
        }
        if block.lang != "gcsl" && block.title.is_none() {
            continue;
        }
        let file = block.title.as_deref().unwrap_or(ALONE);
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &block.code).unwrap();
        if block.lang != "gcsl" {
            continue;
        }
        let next = blocks.get(index + 1).filter(|next| next.joined);
        if let Some(next) = next
            && next.lang == "text"
            && next.title.is_none()
            && !next.says("result")
        {
            say(
                next.line,
                "what the code above gives needs `result`".to_owned(),
            );
        }
        let shown = next.filter(|next| next.says("result") && !next.says("ignore"));
        if block.says("no_run") {
            let ran = run(dir, &format!("gcsl2 check {file}"));
            if !ran.text.is_empty() {
                say(block.line, format!("checking it reports\n{}", ran.text));
            }
            continue;
        }
        if block.title.is_none() && block.code.lines().any(|line| noted(line).is_some()) {
            let mut before = String::new();
            for (offset, line) in block.code.lines().enumerate() {
                let Some((code, value)) = noted(line) else {
                    before.push_str(line);
                    before.push('\n');
                    continue;
                };
                std::fs::write(&path, format!("{before}{code}\n")).unwrap();
                let ran = run(dir, &format!("gcsl2 run {file}"));
                if ran.text != value {
                    let at = block.line + 1 + offset;
                    say(at, format!("`{code}` gives\n{}", ran.text));
                }
            }
            continue;
        }
        let mark = ["invalid", "fails"]
            .into_iter()
            .find(|mark| block.says(mark));
        if block.title.is_some() && shown.is_none() && mark.is_none() {
            continue;
        }
        let ran = run(dir, &format!("gcsl2 run {file}"));
        let text = &ran.text;
        let needed = if ran.ok {
            None
        } else if run(dir, &format!("gcsl2 check {file}")).ok {
            Some("fails")
        } else {
            Some("invalid")
        };
        match (needed, mark) {
            (Some(needed), mark) if mark != Some(needed) => {
                say(block.line, format!("it needs to say `{needed}`\n{text}"));
            }
            (None, Some(mark)) => {
                say(block.line, format!("it says `{mark}`, but works\n{text}"));
            }
            (Some("fails"), _) if shown.is_none() => {
                say(block.line, format!("its error needs to be shown\n{text}"));
            }
            _ => {}
        }
        match shown {
            Some(next) if ran.text != tidy(&next.code) => {
                say(next.line, format!("running it prints\n{}", ran.text));
            }
            None if ran.ok && ran.warned => {
                say(block.line, format!("it is warned about\n{}", ran.text));
            }
            _ => {}
        }
    }
    wrong
}

/// Each command in a console block, with what is shown under it.
fn commands(code: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for line in code.lines() {
        if let Some(command) = line.strip_prefix("$ ") {
            found.push((command.to_owned(), String::new()));
        } else if let Some((_, shown)) = found.last_mut() {
            writeln!(shown, "{line}").unwrap();
        }
    }
    found
}

fn pages(dir: &Path, into: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            pages(&path, into);
        } else if path.extension().is_some_and(|ext| ext == "md") {
            into.push(path);
        }
    }
}

#[test]
fn the_examples_do_what_their_pages_say() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/learn");
    let mut all = Vec::new();
    pages(&root.canonicalize().unwrap(), &mut all);
    // `DOCS=numbers cargo test --test docs` runs only the pages with that in their path.
    if let Ok(only) = std::env::var("DOCS") {
        all.retain(|page| page.to_string_lossy().contains(&only));
    }
    all.sort();
    let next = AtomicUsize::new(0);
    let wrong = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                while let Some(page) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let dir = tempfile::tempdir().unwrap();
                    let found = check(page, dir.path());
                    wrong.lock().unwrap().extend(found);
                }
            });
        }
    });
    let mut wrong = wrong.into_inner().unwrap();
    wrong.sort();
    assert!(wrong.is_empty(), "\n\n{}\n", wrong.join("\n\n"));
}
