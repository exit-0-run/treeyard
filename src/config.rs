//! Per-repo settings from `<data>/treeyard.toml`: merge drivers, landing mode, coordination.
//!
//! The file lives in the data directory, not in the repo tree: it names commands the server
//! runs, so only the server owner may change it (an agent's change must never do that).

use crate::spawn::LockedSpawn;
use anyhow::{Context, Result, bail};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const FILE: &str = "treeyard.toml";

/// Written by `treeyard init`. Every setting is commented out: the defaults behave like git.
pub const TEMPLATE: &str = r#"# TreeYard repo settings (docs/coordination.md). Changes need a server restart.

# [coordination]
# continuous_rebase = true       # rebase open changes onto main after every land
# keep_conflicted = true         # a conflicted change still rebases; land waits until it is resolved
# hold_undoes = false            # land even when it removes lines another agent landed (default: hold, status undoes)
# land_test = "make test"        # land only what passed this command on the rebased change (the bridge runs it)
# land_test_timeout_s = 600
# land_retest_disjoint = false   # keep a passed land test when main moved only in files the change does not touch

# Merge drivers run only where the line merge conflicts; first matching rule wins.
# [merge]
# syntax = "auto"                # "mergiraf" when found on PATH (or set mergiraf = "/path")
# [[merge.driver]]
# paths = ["Cargo.lock"]
# driver = "cargo-lock"          # 3-way merge per [[package]]; add command = "..." to regenerate
# [[merge.driver]]
# paths = ["CHANGELOG.md", "HISTORY.md", "**/registry.txt"]
# driver = "union"
# [[merge.driver]]
# paths = ["package-lock.json", "pnpm-lock.yaml", "poetry.lock", "uv.lock"]
# driver = "regenerate"
# command = "pnpm install --lockfile-only --offline"   # runs in a temp copy of the merged tree

# A program that merges what the drivers left in conflict (`land` with resolve_conflicts = true):
# JSON request on stdin, JSON answer on stdout (docs/coordination.md, "Conflict resolver").
# [merge.resolver]
# enabled = true
# command = ["/usr/local/bin/my-resolver", "--config", "/etc/treeyard/resolve.toml"]
# timeout_s = 30
# max_files = 20
# max_file_bytes = 1048576
# paths_allow = ["**"]
# paths_deny = ["deploy/**", "*.lock"]
# actors = ["claude-*"]          # token names that may ask; empty = everyone who may land
# verify = "cargo test --offline" # a model's answer lands only when this passes on the merged tree
# verify_timeout_s = 600
# verify_rules = false           # true: answers of rules are verified too
# rounds = 3                     # tries when main moves meanwhile

# [landing]
# mode = "direct"                # "queue" (batch tested before main moves) or "optimistic"
# test = "cargo test --offline"  # runs in a temp copy of the tree; exit 0 = pass
# batch = 8
# parallel = 4                   # queue mode: test runs side by side (default: half the cores, at most 4)
# warm = true                    # reuse one test dir per slot: only changed files are written, build output stays
# timeout_s = 600

# [bisect]                       # commands the bisect operation may run (agents pick by name)
# test = "cargo test --offline"  # default; falls back to landing.test
# timeout_s = 600
# [bisect.commands]
# unit = "cargo test --offline --lib"

# [index]                        # derived data: "eager" (background), "lazy" (first query), "off"
# search = "lazy"                # trigram index for grep
# symbols = "lazy"               # tree-sitter symbol index (Rust, Python, Go, JS, TS)
"#;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub coordination: Coordination,
    pub merge: MergeConfig,
    pub landing: Landing,
    pub bisect: Bisect,
    pub index: IndexConfig,
}

/// `[bisect]`: the commands the `bisect` operation may run (agents pick one by name; they can
/// never send a command of their own).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bisect {
    /// Default command; falls back to `landing.test`.
    pub test: Option<String>,
    pub timeout_s: Option<u64>,
    /// Named commands, e.g. `unit = "cargo test --offline -p core"`.
    pub commands: std::collections::BTreeMap<String, String>,
}

/// `[index]`: when derived data is computed. `eager` = in the background after main moves,
/// `lazy` = on the first query that needs it, `off` = never (grep scans every file).
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct IndexConfig {
    pub search: IndexMode,
    pub symbols: IndexMode,
}

impl Default for IndexConfig {
    fn default() -> Self {
        Self { search: IndexMode::Lazy, symbols: IndexMode::Lazy }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexMode {
    Eager,
    #[default]
    Lazy,
    Off,
}

impl Bisect {
    /// The command for `name` (None = the default), with the landing test as the last resort.
    pub fn command(&self, name: Option<&str>, landing: &Landing) -> Result<String> {
        match name {
            Some(n) => self.commands.get(n).cloned().with_context(|| {
                let known: Vec<&String> = self.commands.keys().collect();
                format!("no bisect command {n:?} in treeyard.toml (known: {known:?})")
            }),
            None => self
                .test
                .clone()
                .or_else(|| landing.test.clone())
                .context("set [bisect] test (or landing.test) in treeyard.toml"),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Coordination {
    pub continuous_rebase: bool,
    /// A conflicted change keeps rebasing (each conflict is merged again from its own base and
    /// sides onto the new main); only `land` waits until every conflict is resolved.
    pub keep_conflicted: bool,
    /// A land that removes lines another agent landed (`undoes`) does not land: status `undoes`,
    /// until the lines are back or the owner lands with `undo` and a `reason`. Default on.
    pub hold_undoes: bool,
    /// A shell command that must pass on the exact tree a `land` puts on main (the change rebased
    /// onto that main). `land` then needs a `tested` proof for the current main and head; the
    /// stdio bridge runs the command and gives it. None: no gate.
    pub land_test: Option<String>,
    /// Seconds the bridge lets `land_test` run (default 600).
    pub land_test_timeout_s: Option<u64>,
    /// Whether a land needs a new test when main moved since the test, but only in files the
    /// change does not touch (default true). False: the proof stands, the land rebases and
    /// goes on, and main as a whole was not tested with this change.
    pub land_retest_disjoint: bool,
}

/// Default seconds for `land_test`.
pub const LAND_TEST_TIMEOUT_S: u64 = 600;

impl Default for Coordination {
    fn default() -> Self {
        Self {
            continuous_rebase: false,
            keep_conflicted: false,
            hold_undoes: true,
            land_test: None,
            land_test_timeout_s: None,
            land_retest_disjoint: true,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MergeConfig {
    /// `off` (default), `auto` (mergiraf when installed) or `mergiraf` (must be installed).
    pub syntax: Option<String>,
    /// Path of the mergiraf binary; default: `mergiraf` on PATH.
    pub mergiraf: Option<String>,
    #[serde(rename = "driver")]
    pub drivers: Vec<DriverRule>,
    pub resolver: Resolver,
}

/// `[merge.resolver]`: an outside program that merges the files a `land` leaves in conflict after
/// the drivers (`land` with `resolve_conflicts`). The server never talks to a model itself. Off by
/// default. What a rule made (`origin: "rule"`) lands at once; anything else lands only after
/// `verify` passed on the exact tree that goes to main, and is otherwise a proposal.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Resolver {
    pub enabled: bool,
    /// The program and its arguments (no shell).
    pub command: Vec<String>,
    pub timeout_s: u64,
    /// Most conflicted files in one request; more: the resolver is not asked.
    pub max_files: usize,
    /// Largest side sent and largest content accepted.
    pub max_file_bytes: usize,
    pub paths_allow: Vec<String>,
    pub paths_deny: Vec<String>,
    /// Globs of token names that may ask (on a server without tokens: of the change's agent).
    /// Empty: everyone who may land.
    pub actors: Vec<String>,
    /// Shell command run in a copy of the merged tree; exit 0 = the answer may land.
    pub verify: Option<String>,
    pub verify_timeout_s: u64,
    /// Verify the answers of rules too.
    pub verify_rules: bool,
    /// Tries of one land when main moves while the resolver or the verification runs.
    pub rounds: usize,
}

impl Default for Resolver {
    fn default() -> Self {
        Self {
            enabled: false,
            command: Vec::new(),
            timeout_s: 30,
            max_files: 20,
            max_file_bytes: 1 << 20,
            paths_allow: vec!["**".into()],
            paths_deny: Vec::new(),
            actors: Vec::new(),
            verify: None,
            verify_timeout_s: 600,
            verify_rules: false,
            rounds: 3,
        }
    }
}

impl Resolver {
    fn check(&self) -> Result<()> {
        globs(&self.paths_allow).context("merge.resolver.paths_allow")?;
        globs(&self.paths_deny).context("merge.resolver.paths_deny")?;
        globs(&self.actors).context("merge.resolver.actors")?;
        if self.timeout_s == 0 || self.verify_timeout_s == 0 || self.max_files == 0 || self.max_file_bytes == 0 {
            bail!("merge.resolver: timeout_s, verify_timeout_s, max_files and max_file_bytes must be above 0");
        }
        if self.rounds == 0 || self.rounds > 20 {
            bail!("merge.resolver.rounds must be 1 to 20");
        }
        if self.verify.as_deref().is_some_and(|v| v.trim().is_empty()) {
            bail!("merge.resolver.verify is empty: leave it out for no verification");
        }
        if self.enabled && self.command.first().is_none_or(|c| c.trim().is_empty()) {
            bail!("merge.resolver is enabled but has no command");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DriverRule {
    /// Globs (gitignore style without negation): `Cargo.lock` matches at any depth.
    pub paths: Vec<String>,
    /// `union`, `cargo-lock`, `regenerate`, `ours` or `theirs`.
    pub driver: String,
    /// For `regenerate` (and optionally `cargo-lock`): a shell command run in a temp copy of the
    /// merged tree; afterwards the server reads the path back.
    pub command: Option<String>,
    pub timeout_s: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Direct,
    Queue,
    Optimistic,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Landing {
    pub mode: Mode,
    pub test: Option<String>,
    pub batch: usize,
    /// Queue mode: test runs side by side. Above 1, each queued change is first tested alone on
    /// main and a failing batch tests its prefixes at once; 1 = one run at a time, bisecting.
    pub parallel: usize,
    /// Test in one kept directory per parallel slot, writing only the files that changed since its
    /// last run, so build output (`target/`, `node_modules`) stays warm. `false`: a fresh copy each run.
    pub warm: bool,
    pub timeout_s: u64,
}

/// Half the cores, 1 to 4: preflight runs of a queue step share the machine with the agents.
fn default_parallel() -> usize {
    std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 4))
}

impl Default for Landing {
    fn default() -> Self {
        Self { mode: Mode::Direct, test: None, batch: 8, parallel: default_parallel(), warm: true, timeout_s: 600 }
    }
}

/// A glob set that matches a path at any depth when the glob has no `/` (like gitignore).
pub fn globs(patterns: &[String]) -> Result<GlobSet> {
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        let p = p.trim().trim_start_matches("./");
        if p.is_empty() {
            continue;
        }
        let full = if p.contains('/') { p.trim_start_matches('/').to_string() } else { format!("**/{p}") };
        let glob = |g: &str| GlobBuilder::new(g).literal_separator(true).build();
        b.add(glob(full.trim_end_matches('/')).with_context(|| format!("bad glob {p:?}"))?);
        if p.ends_with('/') || !p.contains(['*', '?', '[']) {
            // A directory name also covers everything below it.
            b.add(glob(&format!("{}/**", full.trim_end_matches('/')))?);
        }
    }
    Ok(b.build()?)
}

pub struct Drivers {
    rules: Vec<(GlobSet, DriverRule)>,
}

impl Drivers {
    pub fn rule(&self, path: &str) -> Option<&DriverRule> {
        self.rules.iter().find(|(g, _)| g.is_match(path)).map(|(_, r)| r)
    }
}

impl Config {
    pub fn load(data: &Path) -> Result<Self> {
        let path = data.join(FILE);
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)?;
        Self::parse_text(&text, &path)
    }

    /// Parses and checks the text of a `treeyard.toml` (`path` names it in errors).
    pub fn parse_text(text: &str, path: &Path) -> Result<Self> {
        let cfg: Config = toml::from_str(text).with_context(|| format!("reading {}", path.display()))?;
        cfg.drivers()?;
        cfg.merge.resolver.check().with_context(|| format!("reading {}", path.display()))?;
        if let Some(s) = &cfg.merge.syntax
            && !["off", "auto", "mergiraf"].contains(&s.as_str())
        {
            bail!("{}: merge.syntax must be off, auto or mergiraf, not {s:?}", path.display());
        }
        if cfg.landing.mode != Mode::Direct && cfg.landing.test.is_none() {
            bail!("{}: landing.mode {:?} needs landing.test", path.display(), cfg.landing.mode);
        }
        Ok(cfg)
    }

    pub fn drivers(&self) -> Result<Drivers> {
        let mut rules = Vec::new();
        for r in &self.merge.drivers {
            if !["union", "cargo-lock", "regenerate", "ours", "theirs"].contains(&r.driver.as_str()) {
                bail!("unknown merge driver {:?}: use union, cargo-lock, regenerate, ours or theirs", r.driver);
            }
            if r.driver == "regenerate" && r.command.is_none() {
                bail!("merge driver regenerate for {:?} needs a command", r.paths);
            }
            rules.push((globs(&r.paths)?, r.clone()));
        }
        Ok(Drivers { rules })
    }

    /// The mergiraf binary to use, if syntax-aware merge is on and the binary runs.
    pub fn mergiraf(&self) -> Result<Option<String>> {
        let mode = self.merge.syntax.as_deref().unwrap_or("off");
        if mode == "off" {
            return Ok(None);
        }
        let bin = self.merge.mergiraf.clone().unwrap_or_else(|| "mergiraf".into());
        let ok = std::process::Command::new(&bin).arg("--version").output_locked().is_ok_and(|o| o.status.success());
        match (ok, mode) {
            (true, _) => Ok(Some(bin)),
            (false, "mergiraf") => bail!("merge.syntax = \"mergiraf\" but {bin} does not run"),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_parses_to_defaults_and_globs_match_at_any_depth() {
        let cfg: Config = toml::from_str(TEMPLATE).unwrap();
        assert!(!cfg.coordination.continuous_rebase && cfg.merge.drivers.is_empty());
        let g = globs(&["Cargo.lock".into(), "docs/".into(), "src/*.rs".into()]).unwrap();
        assert!(g.is_match("Cargo.lock") && g.is_match("crates/x/Cargo.lock"));
        assert!(g.is_match("docs/a/b.md") && g.is_match("src/main.rs"));
        assert!(!g.is_match("src/a/b.rs") && !g.is_match("Cargo.toml"));
    }

    #[test]
    fn resolver_section_is_checked_at_load() {
        let p = Path::new("t.toml");
        let ok = "[merge.resolver]\nenabled = true\ncommand = [\"r\"]\nverify = \"true\"\n";
        let cfg = Config::parse_text(ok, p).unwrap();
        assert!(cfg.merge.resolver.enabled && cfg.merge.resolver.rounds == 3 && cfg.merge.resolver.timeout_s == 30);
        assert!(!Config::parse_text("", p).unwrap().merge.resolver.enabled);
        for bad in [
            "[merge.resolver]\nenabled = true\n",
            "[merge.resolver]\nrounds = 0\n",
            "[merge.resolver]\ntimeout_s = 0\n",
            "[merge.resolver]\npaths_deny = [\"a[\"]\n",
            "[merge.resolver]\nverify = \" \"\n",
            "[merge.resolver]\nurl = \"http://x\"\n",
        ] {
            assert!(Config::parse_text(bad, p).is_err(), "{bad}");
        }
    }

    #[test]
    fn unknown_driver_is_rejected() {
        let cfg: Config = toml::from_str("[[merge.driver]]\npaths = [\"x\"]\ndriver = \"magic\"\n").unwrap();
        assert!(cfg.drivers().is_err());
    }
}
