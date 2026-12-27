"""Task sets of the planner gate: 10 sets of 3 tasks on git-bonsai at PIN, plus a pilot set.

Each task: `id`, `text` (the prompt; also the line the planner reads) and `check`, a bash body that
exits 0 when the task is delivered on the final main. A check sees: BIN (the built git-bonsai), FIX
(tests/fixtures), SRC (the final tree), W (an empty directory, also the cwd) and the helpers
`plant ARGS...` (plants the torvalds fixture into $W/bonsai, state in $st), `code CMD...` (prints the
exit code) and `dbg` (the `debug` output of $st). Every check fails on PIN (`gate.py checks`)."""

REPO = __import__("os").environ.get("PLAN_GATE_REPO", "")  # a clone URL or path of git-bonsai; `setup` needs it
PIN = "f575b108352f00b76c221a6a03bf2be83377f1ad"
TEST = "cargo test --all-features"

CHECK_HEAD = r'''
st="$W/bonsai/state.json"
plant() { "$BIN" plant --from-snapshot "$FIX/torvalds-2026-10-31.json" --state "$st" --out "$W/bonsai" "$@"; }
code() { "$@" >/dev/null 2>&1; echo $?; }
dbg() { "$BIN" debug --state "$st"; }
toml() { mkdir -p "$W/bonsai"; printf '%b' "$1" > "$W/bonsai/bonsai.toml"; }
'''

T = {}


def task(key, text, check):
    T[key] = {"text": " ".join(text.split()), "check": check.strip()}


task("debug-json", """`git-bonsai debug` gets a flag `--json`: instead of the ASCII map and the text lines it prints one
JSON object on stdout with the keys `login` (string), `trunk` (object with `height` and `girth`) and `branches`
(array of objects with at least `name`, `commits` and `lang`). Without the flag the output stays as it is.""", r'''
plant >/dev/null || exit 1
"$BIN" debug --state "$st" --json | python3 -c "
import json,sys
d=json.load(sys.stdin)
assert d['login']=='torvalds' and d['trunk']['height']==24
assert any(b['name']=='linux' and b['commits']==38025 for b in d['branches'])"
''')
task("debug-sort", """`git-bonsai debug` gets an option `--sort anchor|commits` (default `anchor`, the order of today). With
`commits` the branch lines of the summary are printed by total commits, largest first.""", r'''
plant >/dev/null || exit 1
"$BIN" debug --state "$st" --sort commits | grep " commits " | grep -v planted | head -1 | grep -q " linux " || exit 1
dbg | grep " commits " | grep -v planted | head -1 | grep -q " pesconvert "
''')
task("debug-totals", """The text output of `git-bonsai debug` ends with one more line after the branch lines:
`N branches (M pruned)`, for example `8 branches (1 pruned)`.""", r'''
plant >/dev/null || exit 1
dbg | grep -qx "8 branches (1 pruned)"
''')
task("theme-dim", """Add a third theme `dim` (GitHub's dark dimmed): `--theme dim` for `render`, and `dim` in `--themes` for
`grow` and `plant` (file `bonsai-dim.svg`). Its colours: background `#22272e`, text `#adbac7`, muted `#768390`, empty
cell `#2d333b`; choose the remaining ones to fit. `dark,light` stays the default of `--themes`.""", r'''
plant --themes dim >/dev/null || exit 1
grep -qi 22272e "$W/bonsai/bonsai-dim.svg"
''')
task("theme-contrast", """Add a theme `contrast` (high contrast dark): `--theme contrast` for `render`, and `contrast` in
`--themes` for `grow` and `plant` (file `bonsai-contrast.svg`). Its colours: background `#010409`, text `#ffffff`,
muted `#d9dee3`, empty cell `#272b33`; choose the remaining ones to fit. `dark,light` stays the default of `--themes`.""", r'''
plant >/dev/null || exit 1
"$BIN" render --state "$st" --theme contrast --out "$W/c.svg" || exit 1
grep -qi 010409 "$W/c.svg"
''')
task("render-stdout", """`git-bonsai render --out -` writes the SVG to stdout instead of to a file named `-`.""", r'''
plant >/dev/null || exit 1
[ "$("$BIN" render --state "$st" --out - | head -c 4)" = "<svg" ] || exit 1
[ ! -e "$W/-" ]
''')
for key, flag, field, bad in (("flag-growth", "--max-growth-per-day", "max_growth_per_day", "9"),
                              ("flag-bloom", "--bloom-streak-days", "bloom_streak_days", "0"),
                              ("flag-dormant", "--dormant-after-days", "dormant_after_days", "0")):
    task(key, f"""New common flag `{flag} N`: it overrides `{field}` of bonsai.toml the way `--max-branches`
overrides `max_branches`. A value the configuration does not allow is a configuration error (exit code 2).""", rf'''
[ "$(code plant {flag} 2)" = 0 ] || exit 1
[ "$(code "$BIN" plant --from-snapshot "$FIX/torvalds-2026-10-31.json" --state "$W/b/state.json" --out "$W/b" {flag} {bad})" = 2 ]
''')
task("cfg-empty-exclude", """A pattern in `exclude` of bonsai.toml that is empty or only spaces is a configuration error:
a new `ConfigError::EmptyPattern` with the message `exclude holds an empty pattern` (exit code 2).""", r'''
toml 'exclude = [" "]\n'
plant 2>"$W/err"; [ $? = 2 ] || exit 1
grep -q "empty pattern" "$W/err"
''')
task("cfg-dup-pin", """`pin` in bonsai.toml must not name a repo twice (compared without case): a new
`ConfigError::DuplicatePin` with the message `pin lists <name> twice` (exit code 2).""", r'''
toml 'pin = ["linux", "Linux"]\n'
plant 2>"$W/err"; [ $? = 2 ] || exit 1
grep -q "twice" "$W/err"
''')
task("cfg-short-hex", """Colour overrides in `[colors]` of bonsai.toml also accept the short form `#rgb` (each digit
doubled: `#abc` is `#aabbcc`), in the validation and wherever the value is read.""", r'''
toml '[colors]\nC = "#0f0"\n'
[ "$(code plant)" = 0 ]
''')
task("cmd-validate", """New subcommand `git-bonsai validate [--state PATH]` (default `bonsai/state.json`): it reads the
configuration as the other subcommands do, and the state file when it exists, writes nothing, prints `ok` and exits 0.
A bad configuration exits 2, a corrupt state file 4.""", r'''
plant >/dev/null || exit 1
[ "$("$BIN" validate --state "$st")" = ok ] || exit 1
toml 'max_branches = 0\n'
[ "$(code "$BIN" validate --state "$st")" = 2 ]
''')
task("cmd-themes", """New subcommand `git-bonsai themes`: it prints the names of the themes, one per line (`dark`,
`light`).""", r'''
out="$("$BIN" themes)" || exit 1
echo "$out" | grep -qx dark && echo "$out" | grep -qx light
''')
task("cmd-stats", """New subcommand `git-bonsai stats [--state PATH]` (default `bonsai/state.json`): it prints four lines
from the state, `commits: N`, `stars: N`, `repos: N` and `branches: N` (all branches in the state). A missing state
file is exit code 2, as for `debug`.""", r'''
plant >/dev/null || exit 1
out="$("$BIN" stats --state "$st")" || exit 1
echo "$out" | grep -qx "commits: 39104" && echo "$out" | grep -qx "branches: 8"
''')
task("dry-run", """New common flag `--dry-run` for `grow` and `plant`: everything is computed but nothing is written (no
state file, no images), and the summary lines that `debug` prints (without the map) go to stdout.""", r'''
plant --dry-run > "$W/out" || exit 1
[ ! -e "$st" ] && grep -q "^torvalds planted" "$W/out"
''')
task("out-prefix", """New flag `--out-prefix NAME` for `grow` and `plant` (default `bonsai`): the image files are
`<NAME>-<theme>.svg` (and `<NAME>.gif` with `--gif`).""", r'''
plant --out-prefix tree >/dev/null || exit 1
[ -f "$W/bonsai/tree-dark.svg" ] && [ ! -e "$W/bonsai/bonsai-dark.svg" ]
''')
task("ascii-file", """New flag `--ascii` for `grow` and `plant`: it also writes the grid as an ASCII map (the map that
`debug` prints) to `bonsai.txt` in the output directory.""", r'''
plant --ascii >/dev/null || exit 1
[ "$(wc -l < "$W/bonsai/bonsai.txt")" -ge 30 ]
''')
task("min-commits", """New setting `min_commits` in bonsai.toml (default 0) with the common flag `--min-commits N`: a repo
with fewer total commits than N never gets a branch (a pinned repo still does).""", r'''
plant --min-commits 100 >/dev/null || exit 1
dbg | grep -q " linux " && ! dbg | grep -q " pesconvert "
''')
task("exclude-langs", """New setting `exclude_langs` in bonsai.toml (a list of language names, compared without case,
default empty) with the common flag `--exclude-langs A,B`: a repo whose language is in the list never gets a branch
(a pinned repo still does).""", r'''
plant --exclude-langs c >/dev/null || exit 1
! dbg | grep -q " commits C$" && ! dbg | grep -q " linux "
''')
task("glob-classes", """`rules::glob_match` (used by `exclude` and `pin`) also understands character classes: `[abc]`
matches one of the characters, `[a-z]` a range, `[!a]` any other character; matching stays case-insensitive.""", r'''
plant --exclude 'l[h-j]nux' >/dev/null || exit 1
dbg | grep -q " linux " && exit 1
st="$W/b/state.json"
"$BIN" plant --from-snapshot "$FIX/torvalds-2026-10-31.json" --state "$st" --out "$W/b" --exclude 'l[!i]nux' >/dev/null || exit 1
dbg | grep -q " linux "
''')
task("refactor-overrides", """Refactor: the overrides from command-line flags are applied inside `config()` in
`src/main.rs`. Move that into the library: a method `Config::with_overrides(self, max_branches: Option<usize>,
exclude: Option<Vec<String>>) -> Config` in `src/config.rs` that returns the configuration with the given values
replaced (exclude patterns trimmed, empty ones dropped), with a unit test; `config()` in main.rs calls it. The
behaviour must not change.""", r'''
grep -q "fn with_overrides" "$SRC/src/config.rs" && grep -q "with_overrides" "$SRC/src/main.rs"
''')
task("flag-pin", """New common flag `--pin A,B` (comma-separated repo names): it replaces `pin` of bonsai.toml, the way
`--exclude` replaces `exclude`.""", r'''
plant --max-branches 1 --pin uemacs >/dev/null || exit 1
dbg | grep -q " uemacs "
''')
task("log-config", """With `-v`, every subcommand that reads the configuration logs one line to stderr: `config <path>`
when a bonsai.toml was read, `config defaults` when there is none.""", r'''
plant -v 2>"$W/err" >/dev/null || exit 1
grep -qx "config defaults" "$W/err"
''')
task("debug-no-map", """`git-bonsai debug --no-map` prints only the summary lines (the line that starts with the login,
then one line per branch), without the ASCII map.""", r'''
plant >/dev/null || exit 1
"$BIN" debug --state "$st" --no-map | head -1 | grep -q "^torvalds planted"
''')
task("refactor-theme", """Refactor: `theme_of` in `src/main.rs` maps the command-line `ThemeArg` to `palette::Theme`.
Replace it by `impl From<ThemeArg> for Theme` in `src/cli.rs` and use `.into()` (or `Theme::from`) in main.rs; remove
`theme_of`. The behaviour must not change.""", r'''
! grep -q "fn theme_of" "$SRC/src/main.rs" && grep -q "From<ThemeArg> for" "$SRC/src/cli.rs"
''')
task("themes-all", """`--themes` of `grow` and `plant` also accepts `all`: every theme there is.""", r'''
plant --themes all >/dev/null || exit 1
[ -f "$W/bonsai/bonsai-dark.svg" ] && [ -f "$W/bonsai/bonsai-light.svg" ]
''')

SETS = {
    "pilot": ["debug-totals", "cmd-themes", "cfg-dup-pin"],
    "s01": ["debug-json", "debug-sort", "debug-totals"],
    "s02": ["theme-dim", "theme-contrast", "render-stdout"],
    "s03": ["flag-growth", "flag-bloom", "flag-dormant"],
    "s04": ["cfg-empty-exclude", "cfg-dup-pin", "cfg-short-hex"],
    "s05": ["cmd-validate", "cmd-themes", "cmd-stats"],
    "s06": ["dry-run", "out-prefix", "ascii-file"],
    "s07": ["min-commits", "exclude-langs", "glob-classes"],
    "s08": ["flag-pin", "log-config", "refactor-overrides"],
    "s09": ["glob-classes", "debug-no-map", "cfg-dup-pin"],
    "s10": ["theme-dim", "themes-all", "refactor-theme"],
}
COUNTED = [f"s{i:02d}" for i in range(1, 11)]


def tasks_of(name):
    """The tasks of a set as [{id: t1.., key, text, check}]."""
    return [{"id": f"t{i + 1}", "key": k, **T[k]} for i, k in enumerate(SETS[name])]
