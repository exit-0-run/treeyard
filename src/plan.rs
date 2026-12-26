//! The task planner: from a list of tasks in plain text and the repository, which tasks can
//! run at once and which must come one after another (docs/plan.md).
//!
//! No model and no network: the files a task will probably touch are guessed from the words of
//! its text (file names, identifiers that the symbol index defines or the search index finds,
//! words that name a file). Two tasks whose guessed source files overlap are put in order (a
//! refactor first, else the order of the list); the rest run at once. The saved plan gives
//! `open_change` with `task` its base: main when the tasks before it have landed, or the open
//! change of the one task still unlanded (stacked on it), else the reply `wait`.

use anyhow::{Context, Result, bail};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::config::IndexMode;
use crate::model::{Change, ChangeState};
use crate::repo::{Inner, Repo, now};
use crate::symbols::SymbolQuery;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS plans (id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);";

/// Tasks one plan takes.
pub const MAX_TASKS: usize = 200;
/// Guessed source files kept per task, and test or documentation files on top.
const MAX_FILES: usize = 6;
const MAX_SIDE_FILES: usize = 2;
/// A file is kept when it scores at least this, and at least `KEEP_SHARE` of the task's best file.
const MIN_SCORE: f64 = 2.0;
const MIN_SIDE_SCORE: f64 = 1.0;
const KEEP_SHARE: f64 = 0.4;
/// An identifier found in more files than this says nothing about where the task goes.
const COMMON_FILES: usize = 25;
/// Files a `paths:` glob of a task may expand to.
const MAX_GLOB_FILES: usize = 200;

/// A task as given: `text`, optionally its own `id`, the `paths` it will edit (no guessing then)
/// and the tasks it must come `after`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskIn {
    #[serde(default)]
    pub id: Option<String>,
    pub text: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub after: Vec<String>,
}

/// One file a task will probably touch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Guess {
    pub path: String,
    /// `source`, `test`, `doc` or `other`. Only source files (and files given with `paths:`) order tasks.
    pub kind: String,
    pub score: f64,
    /// The evidence, strongest first: `given`, `named`, `defines X`, `mentions X`, `name matches X`.
    pub why: Vec<String>,
    /// Functions and methods of this file that the task names (not types: a class is too wide
    /// to say two tasks meet).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
}

/// What puts two tasks in order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    /// A shared function or method; a refactor comes before every task that shares a file with it.
    Symbols,
    /// Any shared source file (the default: made for two or three agents).
    #[default]
    Files,
    /// Only refactors are ordered against the tasks that share a file with them.
    Refactors,
}

impl std::str::FromStr for Order {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "symbols" => Order::Symbols,
            "files" => Order::Files,
            "refactors" => Order::Refactors,
            _ => bail!("order is symbols, files or refactors"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub text: String,
    pub files: Vec<Guess>,
    /// Tasks that must land (or be built on) before this one starts.
    pub after: Vec<String>,
    /// For each entry of `after`: the files both tasks touch, or `given`.
    pub because: BTreeMap<String, Vec<String>>,
    /// Tasks that share a source file with this one and still run at once with it (they touch
    /// other definitions): where a merge can still conflict.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub beside: BTreeMap<String, Vec<String>>,
    /// 1 = starts at once; N = one more than the latest wave among `after`.
    pub wave: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refactor: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl Task {
    fn paths(&self, keep: impl Fn(&Guess) -> bool) -> BTreeSet<String> {
        self.files.iter().filter(|g| keep(g)).map(|g| g.path.clone()).collect()
    }

    fn given(&self) -> BTreeSet<String> {
        self.paths(|g| g.why.first().is_some_and(|w| w == "given"))
    }

    fn sources(&self) -> BTreeSet<String> {
        self.paths(|g| g.kind == "source")
    }

    fn symbols(&self) -> BTreeSet<String> {
        self.files.iter().flat_map(|g| g.symbols.iter().map(move |s| format!("{}#{s}", g.path))).collect()
    }

    /// Why `self` and `other` must not run at once under `order`: the paths or `path#name`
    /// they share. Files given with `paths:` always count.
    fn meets(&self, other: &Task, order: Order) -> Vec<String> {
        let both =
            |a: BTreeSet<String>, b: BTreeSet<String>| -> BTreeSet<String> { a.intersection(&b).cloned().collect() };
        let mut out = both(self.given(), other.given());
        let files = both(self.sources(), other.sources());
        if order == Order::Files || self.refactor || other.refactor {
            out.extend(files);
        } else if order == Order::Symbols {
            out.extend(both(self.symbols(), other.symbols()));
        }
        out.into_iter().collect()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    /// The main changeset the files were guessed on.
    pub main: String,
    pub created: i64,
    #[serde(default)]
    pub order: Order,
    pub tasks: Vec<Task>,
    /// Task ids by wave: every task of a wave can run at once.
    pub waves: Vec<Vec<String>>,
    /// With `agents`: each agent's tasks in order.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, Vec<String>>,
}

impl Plan {
    pub fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// `{"after": {TASK: [TASK, ...]}}`: the plan file of `bench/t2/t2.py run --plan`.
    pub fn after_json(&self) -> Value {
        let after: BTreeMap<&str, &Vec<String>> =
            self.tasks.iter().filter(|t| !t.after.is_empty()).map(|t| (t.id.as_str(), &t.after)).collect();
        json!({"after": after})
    }
}

// ---- task lists in plain text -------------------------------------------------------------

fn item_start(line: &str) -> Option<&str> {
    let t = line.trim_start();
    for m in ["- [ ] ", "- [x] ", "- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(m) {
            return Some(rest);
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && digits <= 4 {
        let rest = &t[digits..];
        if let Some(r) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some(r);
        }
    }
    None
}

fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
}

/// `ID: text` when the first word ends in a colon and holds a digit, `-` or `_` (so `Note: ...`
/// stays text): `t1: ...`, `h3-secrets: ...`.
fn leading_id(text: &str) -> Option<(&str, &str)> {
    let (head, rest) = text.split_once(':')?;
    let ok =
        valid_id(head) && head.chars().any(|c| c.is_ascii_digit() || c == '-' || c == '_') && rest.starts_with(' ');
    ok.then(|| (head, rest.trim_start()))
}

fn list_of(s: &str) -> Vec<String> {
    s.split([',', ' ']).map(|x| x.trim().trim_matches('`')).filter(|x| !x.is_empty()).map(str::to_string).collect()
}

/// Tasks from plain text: one per list item (`-`, `*`, `1.`; following lines belong to it), or,
/// with no list at all, one per paragraph. Headings are skipped. An item may start with its id
/// (`t1: ...`) and carry lines `paths: a, b` (the files it edits: nothing is guessed then) and
/// `after: t1, t2` (tasks it must follow).
pub fn parse_tasks(text: &str) -> Vec<TaskIn> {
    let listed = text.lines().any(|l| item_start(l).is_some());
    let mut chunks: Vec<Vec<&str>> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        if line.trim_start().starts_with('#') {
            open = false;
            continue;
        }
        if listed {
            if let Some(rest) = item_start(line) {
                chunks.push(vec![rest]);
                open = true;
            } else if open && !line.trim().is_empty() {
                chunks.last_mut().expect("an open item").push(line.trim());
            }
        } else if line.trim().is_empty() {
            open = false;
        } else if open {
            chunks.last_mut().expect("an open paragraph").push(line.trim());
        } else {
            chunks.push(vec![line.trim()]);
            open = true;
        }
    }
    let mut out = Vec::new();
    for lines in chunks {
        let mut t = TaskIn::default();
        let mut body: Vec<&str> = Vec::new();
        for l in lines {
            let low = l.to_ascii_lowercase();
            if let Some(i) = ["paths:", "files:"].iter().find_map(|k| low.starts_with(k).then_some(k.len())) {
                t.paths.extend(list_of(&l[i..]));
            } else if low.starts_with("after:") {
                t.after.extend(list_of(&l[6..]));
            } else {
                body.push(l);
            }
        }
        let joined = body.join(" ");
        let joined = joined.trim();
        match leading_id(joined) {
            Some((id, rest)) => {
                t.id = Some(id.to_string());
                t.text = rest.to_string();
            }
            None => t.text = joined.to_string(),
        }
        if !t.text.is_empty() {
            out.push(t);
        }
    }
    out
}

// ---- words of a task ------------------------------------------------------------------------

const STOPWORDS: &[&str] = &[
    "about",
    "above",
    "after",
    "again",
    "also",
    "always",
    "another",
    "because",
    "before",
    "being",
    "between",
    "both",
    "change",
    "changes",
    "code",
    "could",
    "does",
    "done",
    "each",
    "else",
    "every",
    "existing",
    "file",
    "files",
    "from",
    "function",
    "have",
    "into",
    "keep",
    "like",
    "make",
    "method",
    "more",
    "must",
    "need",
    "needs",
    "never",
    "only",
    "other",
    "should",
    "some",
    "such",
    "support",
    "task",
    "test",
    "tests",
    "than",
    "that",
    "their",
    "them",
    "then",
    "there",
    "these",
    "this",
    "those",
    "through",
    "under",
    "when",
    "where",
    "which",
    "while",
    "will",
    "with",
    "without",
    "would",
    "your",
    "return",
    "returns",
    "value",
    "values",
    "class",
    "module",
    "true",
    "false",
    "none",
    "null",
    "name",
    "names",
    "type",
    "types",
    "line",
    "lines",
    "option",
    "options",
    "default",
    "error",
    "errors",
    "case",
    "cases",
    "work",
    "works",
    "given",
    "instead",
    "used",
    "using",
    "uses",
    "implement",
    "update",
    "remove",
    "create",
    "allow",
    "handle",
    "refactor",
    "rename",
    "move",
    "extract",
    "split",
];

const REFACTOR_WORDS: &[&str] = &[
    "refactor",
    "refactoring",
    "restructure",
    "reorganize",
    "reorganise",
    "extract",
    "rename",
    "move",
    "split",
    "refaktor",
    "refaktoryzacja",
    "przenieś",
    "przenies",
    "wydziel",
    "wydzielić",
    "rozbij",
];

#[derive(Default, Debug, PartialEq)]
struct Terms {
    /// Tokens that look like a path or a file name.
    paths: Vec<String>,
    /// Identifiers: in backticks, or shaped like code (`a_b`, `aB`, `a.b`, `a()`, `--flag`).
    strong: Vec<String>,
    /// Other words of four letters or more.
    weak: Vec<String>,
}

fn push(v: &mut Vec<String>, s: &str) {
    if !s.is_empty() && !v.iter().any(|x| x == s) {
        v.push(s.to_string());
    }
}

fn is_ident(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn code_shaped(s: &str) -> bool {
    let inner_underscore = s.trim_matches('_').contains('_');
    let camel = s.as_bytes().windows(2).any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase());
    inner_underscore || camel
}

fn path_shaped(s: &str) -> bool {
    if s.contains("://") || s.starts_with("--") {
        return false;
    }
    let ext = s.rsplit_once('.').map(|(stem, e)| {
        !stem.is_empty()
            && (1..=5).contains(&e.len())
            && e.chars().all(|c| c.is_ascii_alphanumeric())
            && e.chars().any(|c| c.is_ascii_alphabetic())
    });
    (s.contains('/') && s.chars().any(char::is_alphanumeric)) || ext == Some(true)
}

fn code_span(t: &mut Terms, span: &str) {
    let span = span.trim();
    if path_shaped(span) && !span.contains(char::is_whitespace) && !span.contains('(') {
        push(&mut t.paths, span.trim_matches('/'));
    }
    if let Some(flag) = span.split_whitespace().next().filter(|w| w.starts_with("--") && w.len() > 3) {
        push(&mut t.strong, flag.split('=').next().unwrap_or(flag));
    }
    for part in span.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        if part.len() >= 3 && is_ident(part) && !STOPWORDS.contains(&part.to_lowercase().as_str()) {
            push(&mut t.strong, part);
        }
    }
}

fn terms(text: &str) -> Terms {
    let mut t = Terms::default();
    for (i, piece) in text.split('`').enumerate() {
        if i % 2 == 1 {
            code_span(&mut t, piece);
            continue;
        }
        for raw in piece.split_whitespace() {
            let call = raw.contains('(');
            let word =
                raw.trim_matches(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-' || c == '/' || c == '.'));
            let word = word.split('(').next().unwrap_or(word).trim_end_matches(['.', ',', ':', ';']);
            if word.is_empty() {
                continue;
            }
            if word.starts_with("--") && word.len() > 3 {
                push(&mut t.strong, word.split('=').next().unwrap_or(word));
                continue;
            }
            if path_shaped(word) {
                push(&mut t.paths, word.trim_matches('/'));
                // `module.name` is also two identifiers.
                if !word.contains('/') {
                    for part in word.split('.') {
                        if part.len() >= 3 && is_ident(part) && (code_shaped(part) || call) {
                            push(&mut t.strong, part);
                        }
                    }
                }
                continue;
            }
            let dotted = word.contains('.');
            for part in word.split(['.', '-']) {
                if !is_ident(part) || part.len() < 3 {
                    continue;
                }
                let low = part.to_lowercase();
                if code_shaped(part) || ((call || dotted) && !STOPWORDS.contains(&low.as_str())) {
                    push(&mut t.strong, part);
                } else if part.chars().count() >= 4 && !STOPWORDS.contains(&low.as_str()) {
                    push(&mut t.weak, &low);
                }
            }
        }
    }
    t.weak.retain(|w| !t.strong.iter().any(|s| s.to_lowercase() == *w));
    t
}

fn is_refactor(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric()).any(|w| REFACTOR_WORDS.contains(&w.to_lowercase().as_str()))
}

/// `source`, `test`, `doc` or `other` (settings, lock files, data, files without an extension), from the path alone.
pub fn kind_of(path: &str) -> &'static str {
    let low = path.to_ascii_lowercase();
    let name = low.rsplit('/').next().unwrap_or(&low);
    let stem = name.split('.').next().unwrap_or(name);
    let in_tests =
        low.split('/').rev().skip(1).any(|d| matches!(d, "test" | "tests" | "__tests__" | "spec" | "testing"));
    if in_tests
        || stem.starts_with("test_")
        || stem.ends_with("_test")
        || name.contains(".test.")
        || name.contains(".spec.")
        || stem == "conftest"
    {
        return "test";
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    if matches!(ext, "md" | "rst" | "txt" | "adoc") || low.starts_with("docs/") || low.starts_with("doc/") {
        return "doc";
    }
    // Settings, lock files and data name no code: a task's words match them by chance.
    if matches!(ext, "yml" | "yaml" | "json" | "toml" | "lock" | "ini" | "cfg" | "xml" | "csv" | "svg" | "snap" | "sum")
        || !name.contains('.')
    {
        return "other";
    }
    "source"
}

// ---- guessing files -------------------------------------------------------------------------

#[derive(Default)]
struct Scores(BTreeMap<String, (f64, Vec<(f64, String)>)>, BTreeMap<String, Vec<String>>);

impl Scores {
    fn add(&mut self, path: &str, score: f64, why: String) {
        let e = self.0.entry(path.to_string()).or_default();
        e.0 += score;
        if !e.1.iter().any(|(_, w)| *w == why) {
            e.1.push((score, why));
        }
    }
}

/// What the guesses read from the repository, per plan.
struct Corpus {
    paths: Vec<String>,
    /// Lowercase file stem and directory names -> paths.
    stems: HashMap<String, Vec<usize>>,
    dirs: HashMap<String, Vec<usize>>,
    indexed: bool,
}

impl Corpus {
    fn new(r: &mut Inner, allow: &dyn Fn(&str) -> bool) -> Result<Self> {
        let main = r.main()?;
        let m = r.manifest(&main)?;
        let paths: Vec<String> = m.iter().filter(|(p, _)| allow(p)).map(|(p, _)| p.clone()).collect();
        let mut stems: HashMap<String, Vec<usize>> = HashMap::new();
        let mut dirs: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, p) in paths.iter().enumerate() {
            let mut parts: Vec<&str> = p.split('/').collect();
            let name = parts.pop().unwrap_or_default();
            let stem = name.split('.').next().unwrap_or(name).to_lowercase();
            if !stem.is_empty() {
                stems.entry(stem).or_default().push(i);
            }
            for d in parts {
                let v = dirs.entry(d.to_lowercase()).or_default();
                if v.last() != Some(&i) {
                    v.push(i);
                }
            }
        }
        Ok(Self { paths, stems, dirs, indexed: r.cfg.index.search != IndexMode::Off })
    }

    /// Files a path-shaped token names: the path itself, a path ending in it, or a file name.
    fn named(&self, token: &str) -> Vec<String> {
        if self.paths.binary_search_by(|p| p.as_str().cmp(token)).is_ok() {
            return vec![token.to_string()];
        }
        let tail = format!("/{token}");
        let hits: Vec<String> = self.paths.iter().filter(|p| p.ends_with(&tail)).cloned().collect();
        if !hits.is_empty() || token.contains('/') {
            return hits;
        }
        // `termui.prompt`: the first part may name a module file.
        let stem = token.split('.').next().unwrap_or(token).to_lowercase();
        match self.stems.get(&stem) {
            Some(v) if v.len() <= 3 && token.split('.').count() == 2 => {
                v.iter().map(|i| self.paths[*i].clone()).collect()
            }
            _ => vec![],
        }
    }
}

/// Files that define `name`, each with whether a definition there is a function or method.
fn defs(r: &mut Inner, name: &str, allow: &dyn Fn(&str) -> bool) -> Result<Vec<(String, bool)>> {
    let q = SymbolQuery { name: Some(name.to_string()), max: 200, ..Default::default() };
    let v = r.symbols(None, &q, allow)?;
    let mut out: Vec<(String, bool)> = Vec::new();
    for s in v["symbols"].as_array().into_iter().flatten() {
        let Some(p) = s["path"].as_str() else { continue };
        let func = matches!(s["kind"].as_str(), Some("function" | "method"));
        match out.iter_mut().find(|x| x.0 == p) {
            Some(x) => x.1 |= func,
            None => out.push((p.to_string(), func)),
        }
    }
    Ok(out)
}

/// Files whose text holds `word` as a whole word, with the count of matching lines; none when
/// the word is in more than `COMMON_FILES` files.
fn mentions(r: &mut Inner, c: &Corpus, word: &str, allow: &dyn Fn(&str) -> bool) -> Result<Vec<(String, usize)>> {
    let edge = |ch: Option<char>| if ch.is_some_and(|c| c.is_alphanumeric() || c == '_') { r"\b" } else { "" };
    let pattern = format!("{}{}{}", edge(word.chars().next()), regex::escape(word), edge(word.chars().last()));
    let max = 2000;
    let v = if c.indexed {
        r.grep_indexed(&pattern, None, None, max, allow)?
    } else {
        r.grep_scan(&pattern, None, None, max, allow)?
    };
    if v["truncated"] == true {
        return Ok(vec![]);
    }
    let mut by: BTreeMap<String, usize> = BTreeMap::new();
    for m in v["matches"].as_array().into_iter().flatten() {
        if let Some(p) = m["path"].as_str() {
            *by.entry(p.to_string()).or_default() += 1;
        }
    }
    if by.len() > COMMON_FILES {
        return Ok(vec![]);
    }
    Ok(by.into_iter().collect())
}

fn round(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn guess(r: &mut Inner, c: &Corpus, t: &TaskIn, allow: &dyn Fn(&str) -> bool) -> Result<Vec<Guess>> {
    if !t.paths.is_empty() {
        let set = crate::config::globs(&t.paths)?;
        let mut out: Vec<Guess> = Vec::new();
        for p in c.paths.iter().filter(|p| set.is_match(p.as_str())).take(MAX_GLOB_FILES) {
            out.push(Guess {
                path: p.clone(),
                kind: kind_of(p).into(),
                score: 100.0,
                why: vec!["given".into()],
                symbols: vec![],
            });
        }
        // A path that names no file of main is a file the task will add.
        for p in &t.paths {
            let lit = p.trim_matches('/');
            if !lit.contains(['*', '?', '['])
                && !out.iter().any(|g| g.path == lit || g.path.starts_with(&format!("{lit}/")))
            {
                out.push(Guess {
                    path: lit.into(),
                    kind: kind_of(lit).into(),
                    score: 100.0,
                    why: vec!["given".into(), "new".into()],
                    symbols: vec![],
                });
            }
        }
        return Ok(out);
    }
    let words = terms(&t.text);
    let mut s = Scores::default();
    for token in &words.paths {
        for p in c.named(token) {
            s.add(&p, 10.0, "named".into());
        }
    }
    for id in &words.strong {
        let d = defs(r, id, allow)?;
        if !d.is_empty() && d.len() <= COMMON_FILES {
            let w = 6.0 / (d.len() as f64).sqrt();
            for (p, func) in &d {
                s.add(p, w, format!("defines {id}"));
                if *func {
                    push(s.1.entry(p.clone()).or_default(), id);
                }
            }
        }
        let found = mentions(r, c, id, allow)?;
        let n = found.len() as f64;
        for (p, lines) in &found {
            if d.iter().any(|x| x.0 == *p) {
                continue;
            }
            let w = (2.0 + (*lines).min(6) as f64 * 0.25) / n.sqrt();
            s.add(p, w, format!("mentions {id}"));
        }
    }
    for w in &words.weak {
        if let Some(v) = c.stems.get(w).filter(|v| v.len() <= 10) {
            for i in v {
                s.add(&c.paths[*i], 3.0 / (v.len() as f64).sqrt(), format!("name matches {w}"));
            }
        }
        if let Some(v) = c.dirs.get(w).filter(|v| v.len() <= 10) {
            for i in v {
                s.add(&c.paths[*i], 1.0 / (v.len() as f64).sqrt(), format!("name matches {w}"));
            }
        }
        let mut cap = w.clone();
        if let Some(f) = cap.get_mut(0..1) {
            f.make_ascii_uppercase();
        }
        for name in [w.clone(), cap] {
            let d = defs(r, &name, allow)?;
            if !d.is_empty() && d.len() <= 8 {
                for (p, _) in &d {
                    s.add(p, 2.0 / (d.len() as f64).sqrt(), format!("defines {name}"));
                }
            }
        }
    }
    let mut symbols = s.1;
    let mut all: Vec<Guess> =
        s.0.into_iter()
            .map(|(path, (score, mut why))| {
                why.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
                Guess {
                    kind: kind_of(&path).into(),
                    symbols: symbols.remove(&path).unwrap_or_default(),
                    path,
                    score: round(score),
                    why: why.into_iter().map(|(_, w)| w).take(4).collect(),
                }
            })
            .collect();
    all.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.path.cmp(&b.path)));
    let mut out = Vec::new();
    for kind in ["source", "test", "doc", "other"] {
        let of: Vec<&Guess> = all.iter().filter(|g| g.kind == kind).collect();
        let Some(top) = of.first().map(|g| g.score) else { continue };
        // Tests and documentation only mention what the source defines: a lower floor.
        let (min, max) = if kind == "source" { (MIN_SCORE, MAX_FILES) } else { (MIN_SIDE_SCORE, MAX_SIDE_FILES) };
        let floor = min.max(top * KEEP_SHARE);
        out.extend(of.into_iter().filter(|g| g.score >= floor).take(max).cloned());
    }
    Ok(out)
}

// ---- order ------------------------------------------------------------------------------------

/// Orders tasks whose files are known: `after`, `because`, `wave`, then `waves` and `agents`.
/// Tasks come in list order; a refactor goes before the other tasks it shares files with.
pub fn order(
    mut tasks: Vec<Task>,
    given: &BTreeMap<String, Vec<String>>,
    by: Order,
    agents: usize,
    main: String,
) -> Result<Plan> {
    let n = tasks.len();
    let index: HashMap<String, usize> = tasks.iter().enumerate().map(|(i, t)| (t.id.clone(), i)).collect();
    // Rank: refactors first, then the order of the list.
    let mut rank: Vec<usize> = (0..n).collect();
    rank.sort_by_key(|i| (!tasks[*i].refactor, *i));
    let pos: Vec<usize> = {
        let mut p = vec![0; n];
        for (k, i) in rank.iter().enumerate() {
            p[*i] = k;
        }
        p
    };
    // before[j] = tasks that must come before j, with the reason.
    let mut before: Vec<BTreeMap<usize, Vec<String>>> = vec![BTreeMap::new(); n];
    for (id, deps) in given {
        let j = index[id];
        for d in deps {
            let i = *index.get(d).with_context(|| format!("task {id}: after names no task {d}"))?;
            if i == j {
                bail!("task {id} cannot come after itself");
            }
            before[j].insert(i, vec!["given".into()]);
        }
    }
    for a in 0..n {
        for b in a + 1..n {
            let shared = tasks[a].meets(&tasks[b], by);
            if shared.is_empty() || before[a].contains_key(&b) || before[b].contains_key(&a) {
                continue;
            }
            let (first, second) = if pos[a] < pos[b] { (a, b) } else { (b, a) };
            before[second].insert(first, shared);
        }
    }
    // Topological order (given edges may run against the rank); a cycle is an error.
    let mut done = vec![false; n];
    let mut topo: Vec<usize> = Vec::with_capacity(n);
    while topo.len() < n {
        let next = rank.iter().copied().find(|i| !done[*i] && before[*i].keys().all(|d| done[*d]));
        let Some(i) = next else {
            let left: Vec<&str> = (0..n).filter(|i| !done[*i]).map(|i| tasks[i].id.as_str()).collect();
            bail!("the given after lines form a cycle among tasks {}", left.join(", "));
        };
        done[i] = true;
        topo.push(i);
    }
    // Transitive reduction: drop a dependency that another dependency already implies.
    let mut reach: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    for &j in &topo {
        let mut all = BTreeSet::new();
        for &d in before[j].keys() {
            all.insert(d);
            all.extend(reach[d].iter().copied());
        }
        reach[j] = all;
    }
    let mut wave = vec![1usize; n];
    for &j in &topo {
        let deps: Vec<usize> = before[j].keys().copied().collect();
        let direct: Vec<usize> =
            deps.iter().copied().filter(|d| !deps.iter().any(|o| o != d && reach[*o].contains(d))).collect();
        wave[j] = direct.iter().map(|d| wave[*d] + 1).max().unwrap_or(1);
        let mut sorted = direct.clone();
        sorted.sort_by_key(|d| pos[*d]);
        tasks[j].after = sorted.iter().map(|d| tasks[*d].id.clone()).collect();
        tasks[j].because = sorted.iter().map(|d| (tasks[*d].id.clone(), before[j][d].clone())).collect();
        tasks[j].wave = wave[j];
    }
    for a in 0..n {
        for b in a + 1..n {
            if reach[a].contains(&b) || reach[b].contains(&a) {
                continue;
            }
            let files: Vec<String> = tasks[a].sources().intersection(&tasks[b].sources()).cloned().collect();
            if !files.is_empty() {
                let (ia, ib) = (tasks[a].id.clone(), tasks[b].id.clone());
                tasks[a].beside.insert(ib, files.clone());
                tasks[b].beside.insert(ia, files);
            }
        }
    }
    let depth = wave.iter().copied().max().unwrap_or(0);
    let mut waves: Vec<Vec<String>> = vec![Vec::new(); depth];
    for i in 0..n {
        waves[wave[i] - 1].push(tasks[i].id.clone());
    }
    let mut lanes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if agents > 0 {
        let name = |k: usize| format!("agent-{}", k + 1);
        // Unit-time schedule: each step takes the task and agent that can start earliest; on a tie
        // the agent that did a task before it continues (no hand-over), then list order, then the
        // agent that fewer waiting tasks would continue from.
        let mut free = vec![0usize; agents];
        let mut end: HashMap<usize, usize> = HashMap::new();
        let mut who: HashMap<usize, usize> = HashMap::new();
        while who.len() < n {
            let mut owed = vec![0usize; agents];
            for j in (0..n).filter(|j| !who.contains_key(j)) {
                let mut seen = BTreeSet::new();
                for k in before[j].keys().filter_map(|d| who.get(d)) {
                    if seen.insert(*k) {
                        owed[*k] += 1;
                    }
                }
            }
            let mut best: Option<(usize, bool, usize, usize, usize)> = None;
            for j in (0..n).filter(|j| !who.contains_key(j) && before[*j].keys().all(|d| who.contains_key(d))) {
                let ready = before[j].keys().map(|d| end[d]).max().unwrap_or(0);
                for (k, at) in free.iter().enumerate() {
                    let own = before[j].keys().any(|d| who[d] == k);
                    let key = (ready.max(*at), !own, pos[j], owed[k], k);
                    if best.is_none_or(|b| key < b) {
                        best = Some(key);
                    }
                }
            }
            let Some((start, _, p, _, k)) = best else { break };
            let j = rank[p];
            free[k] = start + 1;
            end.insert(j, start + 1);
            who.insert(j, k);
            tasks[j].agent = Some(name(k));
            lanes.entry(name(k)).or_default().push(tasks[j].id.clone());
        }
    }
    Ok(Plan { main, created: now(), order: by, tasks, waves, agents: lanes })
}

/// Where a task starts: `Ok(None)` on main, `Ok(Some(change))` on top of that open change, or
/// `Err(tasks)` when it must wait for those tasks.
pub type Start = std::result::Result<Option<String>, Vec<String>>;

/// Parameters of the `plan` operation.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct MakeP {
    /// The task list in plain text (`parse_tasks`).
    pub text: Option<String>,
    pub tasks: Option<Vec<TaskIn>>,
    /// Number of agents: the plan then says which agent takes which task.
    pub agents: Option<usize>,
    /// Keep the plan on the server: `open_change` with `task` follows it.
    pub save: Option<bool>,
    /// What puts two tasks in order: `files` (default), `symbols` or `refactors`.
    pub order: Option<String>,
}

/// Builds the search and symbol data of main outside the repo lock (as `grep` and `symbols` do).
pub fn prepare(repo: &Repo) -> Result<()> {
    let (mode, main) = repo.with(|r| Ok((r.cfg.index.search, r.main()?)))?;
    if mode != IndexMode::Off {
        crate::search::prepare(repo, &main)?;
        crate::search::build_index(repo, &main)?;
    }
    crate::symbols::prepare(repo, &main)?;
    Ok(())
}

impl Inner {
    /// Makes a plan for the tasks on main as it is now.
    pub fn plan_make(&mut self, p: MakeP, allow: &dyn Fn(&str) -> bool) -> Result<Plan> {
        let given = match (p.text, p.tasks) {
            (Some(t), None) => parse_tasks(&t),
            (None, Some(t)) => t,
            _ => bail!("plan takes text (a task list in plain text) or tasks ([{{text, id?, paths?, after?}}])"),
        };
        if given.is_empty() {
            bail!("no tasks: give one task per list item (- ...) or per paragraph");
        }
        if given.len() > MAX_TASKS {
            bail!("{} tasks; a plan takes at most {MAX_TASKS}", given.len());
        }
        let by: Order = p.order.as_deref().map(str::parse).transpose()?.unwrap_or_default();
        let agents = p.agents.unwrap_or(0);
        if agents > 64 {
            bail!("agents is at most 64");
        }
        let corpus = Corpus::new(self, allow)?;
        let mut tasks: Vec<Task> = Vec::new();
        let mut after: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (i, t) in given.iter().enumerate() {
            let id = match &t.id {
                Some(id) if valid_id(id) => id.clone(),
                Some(id) => bail!("task id {id:?}: use letters, digits, - _ . (at most 40)"),
                None => format!("t{}", i + 1),
            };
            if tasks.iter().any(|x| x.id == id) {
                bail!("two tasks have the id {id}");
            }
            let text = t.text.trim();
            if text.is_empty() {
                bail!("task {id} has no text");
            }
            if !t.after.is_empty() {
                after.insert(id.clone(), t.after.clone());
            }
            tasks.push(Task {
                id,
                text: text.to_string(),
                files: guess(self, &corpus, t, allow)?,
                after: vec![],
                because: BTreeMap::new(),
                beside: BTreeMap::new(),
                wave: 1,
                refactor: is_refactor(text),
                agent: None,
            });
        }
        order(tasks, &after, by, agents, self.main()?)
    }

    pub fn plan_save(&mut self, plan: &Plan) -> Result<()> {
        self.store.conn().execute("INSERT INTO plans (body) VALUES (?1)", params![serde_json::to_string(plan)?])?;
        self.emit("plan", &[], &[], json!({"tasks": plan.tasks.len(), "waves": plan.waves.len()}));
        Ok(())
    }

    /// The plan saved last.
    pub fn plan_saved(&self) -> Result<Option<Plan>> {
        let mut stmt = self.store.conn().prepare("SELECT body FROM plans ORDER BY id DESC LIMIT 1")?;
        let mut rows = stmt.query([])?;
        match rows.next()? {
            Some(row) => Ok(Some(serde_json::from_str(&row.get::<_, String>(0)?).context("stored plan")?)),
            None => Ok(None),
        }
    }

    /// The changes of each task of `plan`: opened with `task` since the plan was saved.
    fn plan_changes(&self, plan: &Plan) -> Result<HashMap<String, Vec<Change>>> {
        let mut out: HashMap<String, Vec<Change>> = HashMap::new();
        for ch in self.store.changes(None)? {
            if ch.created >= plan.created
                && ch.state != ChangeState::Abandoned
                && let Some(t) = &ch.task
            {
                out.entry(t.clone()).or_default().push(ch);
            }
        }
        Ok(out)
    }

    /// Whether `task` can start now: `Ok(base)` (none = main, some = the open change to stack
    /// on) or `Err(tasks it waits for)`.
    fn plan_base(plan: &Plan, by: &HashMap<String, Vec<Change>>, task: &Task) -> Start {
        let landed = |id: &str| by.get(id).is_some_and(|v| v.iter().any(|c| c.state == ChangeState::Landed));
        let unlanded: Vec<&String> = task.after.iter().filter(|d| !landed(d)).collect();
        match unlanded.as_slice() {
            [] => Ok(None),
            [one] => {
                // An open change of that task with edits: build on it. The tasks it comes after
                // must be in it or on main already, which stacking and landing both give.
                let open =
                    by.get(*one).into_iter().flatten().filter(|c| c.state == ChangeState::Open && c.head != c.base);
                match open.max_by_key(|c| c.created) {
                    Some(c) if plan.task(one).is_some() => Ok(Some(c.id.clone())),
                    _ => Err(vec![(*one).clone()]),
                }
            }
            many => Err(many.iter().map(|s| (*s).clone()).collect()),
        }
    }

    /// The saved plan with the state of every task: `landed`, `open` (its changes), `ready`
    /// (can start now; `stack_on` when it would build on an open change) or `waiting`.
    pub fn plan_status(&mut self, only: Option<&str>, allow: &dyn Fn(&str) -> bool) -> Result<Value> {
        let Some(plan) = self.plan_saved()? else {
            return Ok(json!({"plan": null, "note": "no plan saved: treeyard plan TASKS --save"}));
        };
        if let Some(id) = only
            && plan.task(id).is_none()
        {
            bail!("the plan has no task {id}; its tasks: {}", ids(&plan));
        }
        let by = self.plan_changes(&plan)?;
        let mut tasks = Vec::new();
        let mut ready = Vec::new();
        for t in plan.tasks.iter().filter(|t| only.is_none_or(|id| id == t.id)) {
            let mine = by.get(&t.id).map(Vec::as_slice).unwrap_or_default();
            let changes: Vec<Value> = mine
                .iter()
                .map(|c| json!({"change": c.id, "agent": c.agent, "state": c.state, "edited": c.head != c.base || c.state == ChangeState::Landed}))
                .collect();
            let mut v = serde_json::to_value(t)?;
            if let Some(files) = v["files"].as_array_mut() {
                files.retain(|f| f["path"].as_str().is_some_and(allow));
            }
            let state = if mine.iter().any(|c| c.state == ChangeState::Landed) {
                "landed"
            } else if !mine.is_empty() {
                "open"
            } else {
                match Self::plan_base(&plan, &by, t) {
                    Ok(base) => {
                        ready.push(t.id.clone());
                        if let Some(b) = base {
                            v["stack_on"] = json!(b);
                        }
                        "ready"
                    }
                    Err(w) => {
                        v["waiting_for"] = json!(w);
                        "waiting"
                    }
                }
            };
            v["state"] = json!(state);
            if !changes.is_empty() {
                v["changes"] = json!(changes);
            }
            tasks.push(v);
        }
        let mut out =
            json!({"main": plan.main, "created": plan.created, "order": plan.order, "tasks": tasks, "ready": ready});
        if only.is_none() {
            out["waves"] = json!(plan.waves);
            if !plan.agents.is_empty() {
                out["agents"] = json!(plan.agents);
            }
        }
        Ok(out)
    }

    /// What `open_change` with `task` needs: the task and its base, or the tasks it waits for.
    pub fn plan_start(&mut self, id: &str) -> Result<(Task, Start)> {
        let plan = self
            .plan_saved()?
            .context("no plan saved: open_change with task needs one (treeyard plan TASKS --save)")?;
        let task =
            plan.task(id).with_context(|| format!("the plan has no task {id}; its tasks: {}", ids(&plan)))?.clone();
        let by = self.plan_changes(&plan)?;
        let base = Self::plan_base(&plan, &by, &task);
        Ok((task, base))
    }
}

fn ids(plan: &Plan) -> String {
    plan.tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>().join(", ")
}

/// The plan as text for a terminal.
pub fn render(v: &Value) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let tasks: Vec<&Value> = v["tasks"].as_array().into_iter().flatten().collect();
    let find = |id: &str| tasks.iter().find(|t| t["id"] == id).copied();
    let strs = |x: &Value| -> Vec<String> {
        x.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
    };
    for (i, wave) in v["waves"].as_array().into_iter().flatten().enumerate() {
        let ids = strs(wave);
        let note =
            if i == 0 { "start at once" } else { "start when the tasks they come after have landed, or build on them" };
        let _ = writeln!(out, "wave {} ({} task{}, {note})", i + 1, ids.len(), if ids.len() == 1 { "" } else { "s" });
        for id in ids {
            let Some(t) = find(&id) else { continue };
            let text: String = t["text"].as_str().unwrap_or_default().chars().take(90).collect();
            let mut head = format!("  {id}");
            if let Some(a) = t["agent"].as_str() {
                let _ = write!(head, " [{a}]");
            }
            if let Some(s) = t["state"].as_str() {
                let _ = write!(head, " ({s})");
            }
            let _ = writeln!(out, "{head}: {text}");
            for d in strs(&t["after"]) {
                let why = strs(&t["because"][&d]).join(", ");
                let _ = writeln!(out, "      after {d}: {why}");
            }
            if let Some(b) = t["beside"].as_object().filter(|b| !b.is_empty()) {
                let list: Vec<String> = b.iter().map(|(id, f)| format!("{id} ({})", strs(f).join(", "))).collect();
                let _ = writeln!(out, "      at once with, same file: {}", list.join("; "));
            }
            let files: Vec<String> = t["files"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| {
                    let why = strs(&f["why"]);
                    format!("{} ({})", f["path"].as_str().unwrap_or_default(), why.first().cloned().unwrap_or_default())
                })
                .collect();
            if files.is_empty() {
                let _ = writeln!(out, "      files: none found (give them: a line `paths: a, b` under the task)");
            } else {
                let _ = writeln!(out, "      files: {}", files.join(", "));
            }
        }
    }
    if let Some(agents) = v["agents"].as_object() {
        for (a, list) in agents {
            let _ = writeln!(out, "{a}: {}", strs(list).join(", "));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A task with files `path` or `path#function`.
    fn task(id: &str, files: &[&str], refactor: bool) -> Task {
        let guess = |f: &&str| {
            let (p, sym) = f.split_once('#').map(|(p, s)| (p, vec![s.to_string()])).unwrap_or((f, vec![]));
            Guess { path: p.into(), kind: kind_of(p).into(), score: 5.0, why: vec!["named".into()], symbols: sym }
        };
        Task {
            id: id.into(),
            text: id.into(),
            files: files.iter().map(guess).collect(),
            after: vec![],
            because: BTreeMap::new(),
            beside: BTreeMap::new(),
            wave: 1,
            refactor,
            agent: None,
        }
    }

    #[test]
    fn parses_lists_ids_and_hints() {
        let got = parse_tasks(
            "# Sprint\n\n- t1: Add `--json` to export\n  paths: src/export.py, tests/\n- Fix the retry loop in fetch()\n  after: t1\n\n1. h3-x: third\n",
        );
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].id.as_deref(), Some("t1"));
        assert_eq!(got[0].text, "Add `--json` to export");
        assert_eq!(got[0].paths, vec!["src/export.py", "tests/"]);
        assert_eq!(got[1].id, None);
        assert_eq!(got[1].after, vec!["t1"]);
        assert_eq!(got[2].id.as_deref(), Some("h3-x"));
    }

    #[test]
    fn paragraphs_are_tasks_without_a_list() {
        let got = parse_tasks("Note: keep the header\nof the file.\n\nSecond task here.\n");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].text, "Note: keep the header of the file.");
        assert_eq!(got[0].id, None);
    }

    #[test]
    fn terms_split_paths_identifiers_and_words() {
        let t = terms("Make `Prompt.ask` retry in src/termui.py; parse_args() and the --no-color flag need colours.");
        assert!(t.paths.contains(&"src/termui.py".to_string()));
        assert!(t.strong.contains(&"Prompt".to_string()) && t.strong.contains(&"ask".to_string()));
        assert!(t.strong.contains(&"parse_args".to_string()) && t.strong.contains(&"--no-color".to_string()));
        assert!(t.weak.contains(&"colours".to_string()) && t.weak.contains(&"retry".to_string()));
        assert!(!t.weak.contains(&"need".to_string()));
    }

    #[test]
    fn kinds() {
        assert_eq!(kind_of("tests/test_a.py"), "test");
        assert_eq!(kind_of("src/a_test.go"), "test");
        assert_eq!(kind_of("web/a.spec.ts"), "test");
        assert_eq!(kind_of("README.md"), "doc");
        assert_eq!(kind_of("src/a.rs"), "source");
        assert_eq!(kind_of("action.yml"), "other");
        assert_eq!(kind_of("Cargo.lock"), "other");
        assert_eq!(kind_of("Makefile"), "other");
    }

    #[test]
    fn overlapping_tasks_are_ordered_and_the_rest_run_at_once() {
        let tasks = vec![
            task("a", &["x.py", "tests/test_x.py"], false),
            task("b", &["y.py", "tests/test_x.py"], false),
            task("c", &["x.py"], false),
            task("d", &["x.py", "y.py"], false),
        ];
        let p = order(tasks, &BTreeMap::new(), Order::Files, 2, "m".into()).unwrap();
        // The shared test file orders nothing.
        assert_eq!(p.waves, vec![vec!["a", "b"], vec!["c"], vec!["d"]]);
        assert_eq!(p.task("c").unwrap().after, vec!["a"]);
        // d overlaps a, b and c; a is implied by c.
        assert_eq!(p.task("d").unwrap().after, vec!["b", "c"]);
        assert_eq!(p.task("d").unwrap().because["c"], vec!["x.py"]);
        assert_eq!(p.after_json(), json!({"after": {"c": ["a"], "d": ["b", "c"]}}));
        // The agent that did a continues with c and d.
        assert_eq!(p.agents["agent-1"], vec!["a", "c", "d"]);
        assert_eq!(p.agents["agent-2"], vec!["b"]);
    }

    #[test]
    fn a_refactor_goes_first_and_given_order_wins() {
        let tasks = vec![task("a", &["x.py"], false), task("r", &["x.py"], true), task("z", &["q.py"], false)];
        let p = order(tasks, &BTreeMap::new(), Order::Refactors, 0, "m".into()).unwrap();
        assert_eq!(p.task("a").unwrap().after, vec!["r"]);
        assert_eq!(p.waves[0], vec!["r", "z"]);
        let tasks = vec![task("a", &["x.py"], false), task("r", &["x.py"], true)];
        let given = BTreeMap::from([("r".to_string(), vec!["a".to_string()])]);
        let p = order(tasks, &given, Order::Symbols, 0, "m".into()).unwrap();
        assert_eq!(p.task("r").unwrap().after, vec!["a"]);
        assert_eq!(p.task("r").unwrap().because["a"], vec!["given"]);
        let tasks = vec![task("a", &["x.py"], false), task("b", &["y.py"], false)];
        let cyc = BTreeMap::from([("a".to_string(), vec!["b".to_string()]), ("b".to_string(), vec!["a".to_string()])]);
        assert!(order(tasks, &cyc, Order::Symbols, 0, "m".into()).unwrap_err().to_string().contains("cycle"));
    }

    #[test]
    fn by_symbols_only_a_shared_function_orders_two_tasks() {
        let tasks = || {
            vec![task("a", &["x.py#f"], false), task("b", &["x.py#g"], false), task("c", &["x.py#f", "y.py"], false)]
        };
        let p = order(tasks(), &BTreeMap::new(), Order::Symbols, 0, "m".into()).unwrap();
        assert_eq!(p.waves, vec![vec!["a", "b"], vec!["c"]]);
        assert_eq!(p.task("c").unwrap().because["a"], vec!["x.py#f"]);
        // a and b share the file but not a function: at once, and the plan says so.
        assert_eq!(p.task("a").unwrap().beside, BTreeMap::from([("b".to_string(), vec!["x.py".to_string()])]));
        assert_eq!(p.task("b").unwrap().beside.keys().collect::<Vec<_>>(), ["a", "c"]);
        let p = order(tasks(), &BTreeMap::new(), Order::Refactors, 0, "m".into()).unwrap();
        assert_eq!(p.waves, vec![vec!["a", "b", "c"]]);
        let p = order(tasks(), &BTreeMap::new(), Order::Files, 0, "m".into()).unwrap();
        assert_eq!(p.waves.len(), 3);
    }
}
