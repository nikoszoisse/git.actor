//! Integration tests ported from the Python MVP scenarios:
//! human commit, good agent commit, reverted agent commit, agent + fix.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_git-actor")
}

fn temp_repo(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "git-actor-test-{name}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.name", "Nikos"]);
    git(&dir, &["config", "user.email", "nikos@example.com"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    dir
}

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env_remove("GIT_ACTOR_AGENT")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn actor(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .env_remove("GIT_ACTOR_AGENT")
        .env_remove("GIT_ACTOR_MODEL")
        .env_remove("GIT_ACTOR_SESSION")
        .env_remove("GIT_ACTOR_HUMAN")
        .output()
        .unwrap()
}

fn commit_file(repo: &Path, file: &str, content: &str, message: &str) -> String {
    std::fs::write(repo.join(file), content).unwrap();
    git(repo, &["add", file]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"])
}

fn stamped(subject: &str, agent: &str, model: &str) -> String {
    let out = actor(&[
        "stamp",
        "--agent",
        agent,
        "--model",
        model,
        "--session",
        "sess-1",
        "--human",
        "nikos",
        "--message",
        subject,
    ]);
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

/// The canonical scenario: 6 commits, 3 agent / 3 human, one of each outcome.
fn scenario_repo() -> PathBuf {
    let repo = temp_repo("scenario");
    commit_file(&repo, "README.md", "hi\n", "Initial commit");
    // Good agent commit — survives clean.
    commit_file(
        &repo,
        "parser.rs",
        "fn parse() {}\n",
        &stamped("Add parser", "mate", "claude-x"),
    );
    // Bad agent commit — reverted.
    let bad = commit_file(
        &repo,
        "bad.rs",
        "fn bad() {}\n",
        &stamped("Add bad thing", "cursor", "gpt-x"),
    );
    git(&repo, &["revert", "--no-edit", &bad]);
    // Flaky agent commit — needs a fix.
    commit_file(
        &repo,
        "flaky.rs",
        "fn flaky() { panic!() }\n",
        &stamped("Add flaky", "mate", "claude-x"),
    );
    commit_file(&repo, "flaky.rs", "fn flaky() {}\n", "fix: flaky no longer panics");
    repo
}

#[test]
fn stamp_appends_trailers() {
    let out = stamped("Add parser", "mate", "claude-x");
    assert_eq!(
        out,
        "Add parser\n\nAgent: mate\nModel: claude-x\nSession: sess-1\n\
         Human-Reviewer: nikos\nActor-Version: 0.1.0\n"
    );
}

#[test]
fn stamp_is_idempotent() {
    let once = stamped("Add parser", "mate", "claude-x");
    let out = actor(&[
        "stamp",
        "--agent",
        "cursor",
        "--model",
        "gpt-x",
        "--message",
        &once,
    ]);
    let twice = String::from_utf8(out.stdout).unwrap();
    assert_eq!(twice.matches("Agent:").count(), 1);
    assert!(twice.contains("Agent: cursor"));
    assert!(!twice.contains("Session:")); // omitted fields stay omitted
}

#[test]
fn stamp_reads_env_and_stdin() {
    let mut child = Command::new(bin())
        .arg("stamp")
        .env("GIT_ACTOR_AGENT", "mate")
        .env("GIT_ACTOR_MODEL", "claude-x")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child.stdin.take().unwrap().write_all(b"Subject\n").unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Agent: mate"));
    assert!(text.contains("Model: claude-x"));
}

#[test]
fn report_counts_and_outcomes() {
    let repo = scenario_repo();
    let out = actor(&["report", "--repo", repo.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Commits: 6  (3 agent, 3 human, 50.0% agent-written)"), "{text}");
    assert!(text.contains("mate: 2"), "{text}");
    assert!(text.contains("cursor: 1"), "{text}");
    assert!(text.contains("claude-x: 2"), "{text}");
    assert!(text.contains("gpt-x: 1"), "{text}");
    assert!(text.contains("nikos: 3"), "{text}");
    assert!(text.contains("survived clean (positive):  1"), "{text}");
    assert!(text.contains("needed a fix (needs_fix):   1"), "{text}");
    assert!(text.contains("reverted (negative):        1"), "{text}");
}

#[test]
fn report_json_shape() {
    let repo = scenario_repo();
    let out = actor(&["report", "--repo", repo.to_str().unwrap(), "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["total_commits"], 6);
    assert_eq!(v["agent_commits"], 3);
    assert_eq!(v["agent_percent"], 50.0);
    assert_eq!(v["per_agent"]["mate"], 2);
    assert_eq!(v["outcomes"]["positive"], 1);
    assert_eq!(v["outcomes"]["needs_fix"], 1);
    assert_eq!(v["outcomes"]["negative"], 1);
}

#[test]
fn export_labels() {
    let repo = scenario_repo();
    let out = actor(&["export", "--repo", repo.to_str().unwrap()]);
    assert!(out.status.success());
    let rows: Vec<serde_json::Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 6);
    let by_subject = |s: &str| rows.iter().find(|r| r["subject"] == s).unwrap();
    assert_eq!(by_subject("Initial commit")["label"], "human");
    let good = by_subject("Add parser");
    assert_eq!(good["label"], "positive");
    assert_eq!(good["agent"], "mate");
    assert_eq!(good["reviewer"], "nikos");
    assert_eq!(good["survived"], true);
    let bad = by_subject("Add bad thing");
    assert_eq!(bad["label"], "negative");
    assert_eq!(bad["survived"], false);
    assert!(bad["reverted_by"].is_string());
    let flaky = by_subject("Add flaky");
    assert_eq!(flaky["label"], "needs_fix");
    assert_eq!(flaky["fixup_commits"].as_array().unwrap().len(), 1);
}

#[test]
fn hook_stamps_agent_and_leaves_human() {
    let repo = temp_repo("hook");
    commit_file(&repo, "a.txt", "a\n", "init");
    let out = actor(&["install-hook", "--repo", repo.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let hook = repo.join(".git/hooks/prepare-commit-msg");
    assert!(hook.exists());

    // Invoke the hook exactly as git does (sandbox git may disable hooks).
    let msg = repo.join("msg.txt");
    std::fs::write(&msg, "Agent work\n").unwrap();
    let out = Command::new(&hook)
        .arg(&msg)
        .env("GIT_ACTOR_AGENT", "mate")
        .env("GIT_ACTOR_MODEL", "claude-x")
        .env("GIT_ACTOR_HUMAN", "nikos")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(&msg).unwrap();
    assert!(text.contains("Agent: mate"), "{text}");
    assert!(text.contains("Human-Reviewer: nikos"), "{text}");

    // Human commit: no env, untouched.
    std::fs::write(&msg, "Human work\n").unwrap();
    let out = Command::new(&hook)
        .arg(&msg)
        .env_remove("GIT_ACTOR_AGENT")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(std::fs::read_to_string(&msg).unwrap(), "Human work\n");
}

#[test]
fn hook_refuses_to_clobber_foreign() {
    let repo = temp_repo("foreign");
    commit_file(&repo, "a.txt", "a\n", "init");
    let hook = repo.join(".git/hooks/prepare-commit-msg");
    std::fs::write(&hook, "#!/bin/sh\necho mine\n").unwrap();

    let out = actor(&["install-hook", "--repo", repo.to_str().unwrap()]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--force"));
    assert!(std::fs::read_to_string(&hook).unwrap().contains("echo mine"));

    let out = actor(&["install-hook", "--repo", repo.to_str().unwrap(), "--force"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(std::fs::read_to_string(&hook).unwrap().contains("git.actor"));
    let backup = repo.join(".git/hooks/prepare-commit-msg.bak");
    assert!(std::fs::read_to_string(&backup).unwrap().contains("echo mine"));
}
