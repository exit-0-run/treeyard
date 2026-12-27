//! The task planner (`src/plan.rs`): guessed files and order on a small Python project, the
//! saved plan behind `open_change` with `task` (wait, build on an open change, main), and the
//! native `start` with `task` through the built binary.

mod common;

use common::{git, spawn_server};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use treeyard::repo::Repo;
use treeyard::rpc::call;

const TERMUI: &str = "def prompt(text, default=None):\n    return input(text) or default\n\n\ndef confirm(text):\n    return prompt(text) == 'y'\n";
const FORMATTING: &str = "class HelpFormatter:\n    def write_usage(self, prog):\n        return 'Usage: ' + prog\n\n\ndef wrap_text(text, width=78):\n    return text\n";
const CORE: &str = "from .formatting import HelpFormatter\n\n\nclass Command:\n    def get_help(self):\n        return HelpFormatter().write_usage('x')\n";
const UTILS: &str = "def echo(message):\n    print(message)\n";
const TEST_ALL: &str =
    "from pkg.termui import prompt\nfrom pkg.formatting import wrap_text\nfrom pkg.utils import echo\n";

const TASKS: &str = "\
# This week

- t1: Give `prompt` a `max_attempts` argument: after that many empty answers it returns the default.
- t2: `wrap_text` must keep paragraphs apart (a blank line stays a blank line).
- t3: Refactor termui: move `prompt` and `confirm` into a new class Prompter, keep the functions as thin wrappers.
- t4: echo() gets a `file` argument like print.
- t5: `prompt` gets a `hide_input` flag.
- t7: confirm() accepts yes and no in any letter case.
- t6: Write the release checklist.
  paths: RELEASING.md
";

fn fixture(root: &Path) -> PathBuf {
    let src = root.join("src");
    std::fs::create_dir_all(src.join("pkg")).unwrap();
    std::fs::create_dir_all(src.join("tests")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    for (p, body) in [
        ("pkg/termui.py", TERMUI),
        ("pkg/formatting.py", FORMATTING),
        ("pkg/core.py", CORE),
        ("pkg/utils.py", UTILS),
        ("tests/test_all.py", TEST_ALL),
        ("README.md", "# pkg\n\nUse prompt and echo.\n"),
    ] {
        std::fs::write(src.join(p), body).unwrap();
    }
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "fixture"]);
    src
}

fn open(root: &Path) -> Repo {
    let src = fixture(root);
    let data = root.join("data");
    Repo::init(&data, &src, "main", None).unwrap();
    Repo::open(&data).unwrap()
}

fn task<'a>(plan: &'a Value, id: &str) -> &'a Value {
    plan["tasks"].as_array().unwrap().iter().find(|t| t["id"] == id).unwrap_or_else(|| panic!("no task {id}"))
}

fn files(plan: &Value, id: &str, kind: &str) -> Vec<String> {
    task(plan, id)["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["kind"] == kind)
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect()
}

fn strs(v: &Value) -> Vec<&str> {
    v.as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect()
}

#[test]
fn plan_guesses_files_and_orders_only_tasks_that_share_them() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = open(tmp.path());
    let plan = call(&repo, "plan", json!({"text": TASKS, "agents": 3, "order": "symbols"})).unwrap();
    assert_eq!(plan["saved"], false);

    // Files: from identifiers the symbol index defines, a module name, and a given path.
    assert_eq!(files(&plan, "t1", "source"), ["pkg/termui.py"]);
    assert_eq!(files(&plan, "t2", "source"), ["pkg/formatting.py"]);
    assert_eq!(files(&plan, "t3", "source"), ["pkg/termui.py"]);
    assert_eq!(files(&plan, "t4", "source"), ["pkg/utils.py"]);
    assert_eq!(files(&plan, "t5", "source"), ["pkg/termui.py"]);
    assert_eq!(files(&plan, "t1", "test"), ["tests/test_all.py"]);
    let why = strs(&task(&plan, "t1")["files"][0]["why"]);
    assert!(why.contains(&"defines prompt"), "{why:?}");
    let given = &task(&plan, "t6")["files"][0];
    assert_eq!(given["path"], "RELEASING.md");
    assert_eq!(strs(&given["why"]), ["given", "new"]);

    // Order: the three termui tasks form a chain with the refactor first; the test file they
    // all import orders nothing; the rest start at once.
    assert_eq!(task(&plan, "t3")["refactor"], true);
    assert_eq!(strs(&task(&plan, "t1")["after"]), ["t3"]);
    assert_eq!(strs(&task(&plan, "t5")["after"]), ["t1"]);
    assert_eq!(strs(&task(&plan, "t1")["because"]["t3"]), ["pkg/termui.py"]);
    assert_eq!(strs(&task(&plan, "t5")["because"]["t1"]), ["pkg/termui.py#prompt"]);
    // t7 edits another function of the same file: after the refactor, at once with t1 and t5.
    assert_eq!(strs(&task(&plan, "t7")["after"]), ["t3"]);
    assert_eq!(task(&plan, "t7")["beside"], json!({"t1": ["pkg/termui.py"], "t5": ["pkg/termui.py"]}));
    assert_eq!(plan["waves"], json!([["t2", "t3", "t4", "t6"], ["t1", "t7"], ["t5"]]));
    assert_eq!(plan["after_json"], json!({"after": {"t1": ["t3"], "t5": ["t1"], "t7": ["t3"]}}));
    // Three agents: the chain stays with the agent that did the refactor.
    assert_eq!(
        plan["agents"],
        json!({"agent-1": ["t3", "t1", "t5"], "agent-2": ["t2", "t7"], "agent-3": ["t4", "t6"]})
    );
    // By files (the default), t7 joins the chain.
    let by_files = call(&repo, "plan", json!({"text": TASKS, "order": "files"})).unwrap();
    assert_eq!(by_files["waves"].as_array().unwrap().len(), 4);
    assert_eq!(strs(&task(&by_files, "t7")["after"]), ["t5"]);
    assert_eq!(call(&repo, "plan", json!({"text": TASKS})).unwrap()["waves"], by_files["waves"]);

    // Nothing was saved, so a task cannot start.
    let err = call(&repo, "open_change", json!({"agent": "a", "task": "t1"})).unwrap_err();
    assert!(format!("{err:#}").contains("no plan saved"), "{err:#}");
    assert!(call(&repo, "plan_status", json!({})).unwrap()["plan"].is_null());

    // The same plan without the search index (a scan).
    std::fs::write(tmp.path().join("data/treeyard.toml"), "[index]\nsearch = \"off\"\n").unwrap();
    let scan = call(
        &Repo::open(&tmp.path().join("data")).unwrap(),
        "plan",
        json!({"text": TASKS, "agents": 3, "order": "symbols"}),
    )
    .unwrap();
    assert_eq!(scan["tasks"], plan["tasks"]);
}

#[test]
fn plan_errors_name_the_fault() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = open(tmp.path());
    let err = |p: Value| format!("{:#}", call(&repo, "plan", p).unwrap_err());
    assert!(err(json!({"text": "# only a heading\n"})).contains("no tasks"));
    assert!(err(json!({})).contains("text"));
    assert!(err(json!({"tasks": [{"id": "a", "text": "x"}, {"id": "a", "text": "y"}]})).contains("two tasks"));
    assert!(err(json!({"tasks": [{"id": "a", "text": "x", "after": ["zz"]}]})).contains("no task zz"));
    assert!(err(json!({"text": "- a1: x\n  after: b1\n- b1: y\n  after: a1\n"})).contains("cycle"));
}

#[test]
fn a_saved_plan_gives_each_task_its_base() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = open(tmp.path());
    let plan = call(&repo, "plan", json!({"text": TASKS, "save": true})).unwrap();
    assert_eq!(plan["saved"], true);
    let st = call(&repo, "plan_status", json!({})).unwrap();
    assert_eq!(strs(&st["ready"]), ["t2", "t3", "t4", "t6"]);
    assert_eq!(task(&st, "t1")["state"], "waiting");
    assert_eq!(strs(&task(&st, "t1")["waiting_for"]), ["t3"]);

    // t1 comes after t3, which nobody has started: wait, and nothing is opened.
    let w = call(&repo, "open_change", json!({"agent": "bob", "task": "t1"})).unwrap();
    assert_eq!(w["status"], "wait");
    assert_eq!(strs(&w["waiting_for"]), ["t3"]);
    assert_eq!(call(&repo, "changes", json!({})).unwrap()["changes"].as_array().unwrap().len(), 0);

    // t3 starts on main with the plan's intent and paths.
    let t3 = call(&repo, "open_change", json!({"agent": "alice", "task": "t3"})).unwrap();
    assert_eq!(t3["task"], "t3");
    assert!(t3["intent"].as_str().unwrap().starts_with("Refactor termui"));
    assert_eq!(strs(&t3["declared"]["paths"]), ["pkg/termui.py"]);
    assert!(t3["built_on"].is_null());
    let t3id = t3["id"].as_str().unwrap();
    // Open but without edits: there is nothing to build on yet.
    assert_eq!(call(&repo, "open_change", json!({"agent": "bob", "task": "t1"})).unwrap()["status"], "wait");
    assert!(
        format!("{:#}", call(&repo, "open_change", json!({"agent": "bob", "task": "t1", "base": t3id})).unwrap_err())
            .contains("not both")
    );

    // t3 sends edits: t1 builds on the unfinished change and sees them.
    let refactored = format!("class Prompter:\n    pass\n\n\n{TERMUI}");
    call(&repo, "apply", json!({"change": t3id, "edits": [{"path": "pkg/termui.py", "content": refactored}]})).unwrap();
    let st = call(&repo, "plan_status", json!({"task": "t1"})).unwrap();
    assert_eq!(st["tasks"][0]["state"], "ready");
    assert_eq!(st["tasks"][0]["stack_on"], t3id);
    let t1 = call(&repo, "open_change", json!({"agent": "bob", "intent": "max attempts", "task": "t1"})).unwrap();
    let t1id = t1["id"].as_str().unwrap();
    assert_eq!(t1["built_on"]["change"], t3id);
    assert_eq!(t1["built_on"]["agent"], "alice");
    assert_eq!(strs(&t1["stacked_on"]), [t3id]);
    assert_eq!(t1["intent"], "max attempts");
    assert_eq!(t1["overlaps"], json!([]), "the change it builds on is not reported as an overlap");
    let seen = call(&repo, "read", json!({"path": "pkg/termui.py", "at": t1id})).unwrap();
    assert!(seen["content"].as_str().unwrap().starts_with("class Prompter"));

    // t5 comes after t1, which is open with no edits: wait. t1 edits and lands only after t3.
    assert_eq!(
        strs(&call(&repo, "open_change", json!({"agent": "eve", "task": "t5"})).unwrap()["waiting_for"]),
        ["t1"]
    );
    let edit =
        json!([{"path": "pkg/termui.py", "replace": {"old": "default=None", "new": "default=None, max_attempts=3"}}]);
    call(&repo, "apply", json!({"change": t1id, "edits": edit})).unwrap();
    assert_eq!(call(&repo, "land", json!({"change": t1id})).unwrap()["status"], "waiting");
    assert_eq!(call(&repo, "land", json!({"change": t3id})).unwrap()["status"], "landed");
    assert_eq!(call(&repo, "land", json!({"change": t1id})).unwrap()["status"], "landed");
    let main = call(&repo, "read", json!({"path": "pkg/termui.py"})).unwrap();
    let text = main["content"].as_str().unwrap();
    assert!(text.starts_with("class Prompter") && text.contains("max_attempts=3"), "{text}");

    // Everything before t5 has landed: it starts on main.
    let t5 = call(&repo, "open_change", json!({"agent": "eve", "task": "t5"})).unwrap();
    assert!(t5["built_on"].is_null() && t5["stacked_on"].is_null());
    let st = call(&repo, "plan_status", json!({})).unwrap();
    let states: Vec<&str> = st["tasks"].as_array().unwrap().iter().map(|t| t["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["landed", "ready", "landed", "ready", "open", "waiting", "ready"]);
    assert_eq!(task(&st, "t5")["changes"][0]["agent"], "eve");

    // A new plan replaces the old one: its tasks start fresh.
    call(&repo, "plan", json!({"tasks": [{"id": "t1", "text": "echo() again"}], "save": true})).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let st = call(&repo, "plan_status", json!({})).unwrap();
    assert_eq!(st["tasks"].as_array().unwrap().len(), 1);
    assert!(call(&repo, "open_change", json!({"agent": "a", "task": "t5"})).is_err());
}

fn bridge_call(
    child: &mut (std::process::ChildStdin, BufReader<std::process::ChildStdout>),
    id: u64,
    method: &str,
    params: Value,
) -> Value {
    writeln!(child.0, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap();
    let mut line = String::new();
    child.1.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn native_start_with_a_task_waits_then_builds_on_the_open_change() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Arc::new(open(tmp.path()));
    call(&repo, "plan", json!({"text": TASKS, "save": true})).unwrap();
    let url = spawn_server(repo.clone());
    let tmpdir = tmp.path().join("tmpdir");
    std::fs::create_dir_all(&tmpdir).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_treeyard"))
        .args(["mcp", "--url", &url, "--agent", "bob", "--tools", "native"])
        .env("TMPDIR", &tmpdir)
        .env("TREEYARD_START_WAIT_S", "1")
        .env_remove("TREEYARD_TOKEN")
        .current_dir(tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut io = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
    bridge_call(&mut io, 1, "initialize", json!({}));
    let mut tool = |id: u64, args: Value| -> Value {
        let r = bridge_call(&mut io, id, "tools/call", json!({"name": "start", "arguments": args}));
        assert_ne!(r["result"]["isError"], true, "{r}");
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    // Nobody works on t3: the start gives up after its wait and says to call again.
    let w = tool(2, json!({"task": "t1"}));
    assert_eq!(w["status"], "wait");
    assert_eq!(strs(&w["waiting_for"]), ["t3"]);
    assert!(w["advice"].as_str().unwrap().contains("Call start again"));

    // t3 sends its edits while bob's start waits: bob's start returns with a directory that holds them.
    let t3 = call(&repo, "open_change", json!({"agent": "alice", "task": "t3"})).unwrap();
    let t3id = t3["id"].as_str().unwrap().to_string();
    let r2 = repo.clone();
    let sender = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let body = format!("class Prompter:\n    pass\n\n\n{TERMUI}");
        call(&r2, "apply", json!({"change": t3id, "edits": [{"path": "pkg/termui.py", "content": body}]})).unwrap();
    });
    let s = tool(3, json!({"task": "t1"}));
    sender.join().unwrap();
    assert_eq!(s["task"], "t1");
    assert_eq!(s["built_on"]["agent"], "alice");
    let dir = PathBuf::from(s["dir"].as_str().unwrap());
    assert!(std::fs::read_to_string(dir.join("pkg/termui.py")).unwrap().starts_with("class Prompter"));
    drop(io);
    child.wait().unwrap();
}

#[test]
fn the_plan_command_prints_waves_and_the_kit_file() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Arc::new(open(tmp.path()));
    let url = spawn_server(repo);
    let tasks = tmp.path().join("tasks.md");
    std::fs::write(&tasks, TASKS).unwrap();
    let run = |args: &[&str]| -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_treeyard"))
            .arg("plan")
            .args(args)
            .args(["--url", &url])
            .env_remove("TREEYARD_TOKEN")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(run(&[]).contains("no plan saved"));
    let text = run(&[tasks.to_str().unwrap(), "--agents", "2", "--save", "--order", "symbols"]);
    assert!(text.starts_with("wave 1 (4 tasks, start at once)\n"), "{text}");
    assert!(text.contains("      at once with, same file: t1 (pkg/termui.py); t5 (pkg/termui.py)\n"), "{text}");
    assert!(text.contains("  t1 [agent-") && text.contains("      after t3: pkg/termui.py\n"), "{text}");
    assert!(text.contains("files: pkg/termui.py (defines prompt)"), "{text}");
    assert!(text.contains("\nagent-1: ") && text.contains("saved: "), "{text}");
    let after: Value =
        serde_json::from_str(&run(&[tasks.to_str().unwrap(), "--after-json", "--order", "symbols"])).unwrap();
    assert_eq!(after, json!({"after": {"t1": ["t3"], "t5": ["t1"], "t7": ["t3"]}}));
    let status = run(&[]);
    assert!(status.contains("  t3 [agent-") && status.contains("(ready)") && status.contains("(waiting)"), "{status}");
}
