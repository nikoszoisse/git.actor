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
    // Isolated HOME: no agents detected unless a test sets up a fake one.
    Command::new(bin())
        .args(args)
        .env("HOME", "/nonexistent-git-actor-test-home")
        .env_remove("GIT_ACTOR_AGENT")
        .env_remove("GIT_ACTOR_MODEL")
        .env_remove("GIT_ACTOR_SESSION")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("COPILOT_AGENT_SESSION_ID")
        .env_remove("CODEX_THREAD_ID")
        .env_remove("GIT_ACTOR_HUMAN")
        .env_remove("ANTHROPIC_MODEL")
        .env_remove("AIDER_MODEL")
        .output()
        .unwrap()
}

/// Run git-actor with a fake HOME and extra env vars.
fn actor_home(home: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(bin());
    cmd.args(args)
        .env("HOME", home)
        .env_remove("GIT_ACTOR_AGENT")
        .env_remove("GIT_ACTOR_MODEL")
        .env_remove("GIT_ACTOR_SESSION")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("COPILOT_AGENT_SESSION_ID")
        .env_remove("CODEX_THREAD_ID")
        .env_remove("GIT_ACTOR_HUMAN")
        .env_remove("ANTHROPIC_MODEL")
        .env_remove("AIDER_MODEL");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn fake_home(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "git-actor-test-home-{name}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A HOME with Claude Code, Cursor, Copilot and Aider all "installed".
fn home_with_agents() -> PathBuf {
    let home = fake_home("agents");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(
        home.join(".claude/settings.json"),
        r#"{"model": "claude-sonnet-4-5"}"#,
    )
    .unwrap();
    std::fs::create_dir_all(home.join(".cursor")).unwrap();
    std::fs::create_dir_all(home.join(".config/Cursor/User")).unwrap();
    std::fs::write(
        home.join(".config/Cursor/User/settings.json"),
        r#"{"cursor.chat.model": "gpt-5"}"#,
    )
    .unwrap();
    std::fs::create_dir_all(home.join(".vscode/extensions/github.copilot-1.0.0")).unwrap();
    std::fs::write(home.join(".aider.conf.yml"), "model: gpt-5-mini\n").unwrap();
    home
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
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
        "Add parser\n\nAgent: mate\nModel: claude-x\nModel-Source: self-reported\n\
         Session: sess-1\nHuman-Reviewer: nikos\nActor-Version: 0.3.0\n"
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
    // Session from the first stamp is preserved (self-reported chain).
    assert!(twice.contains("Session: sess-1"));
}

#[test]
fn stamp_reads_env_and_stdin() {
    let mut child = Command::new(bin())
        .arg("stamp")
        .env("HOME", "/nonexistent-git-actor-test-home")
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
    assert!(text.contains("Model-Source: env"));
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
        .env("HOME", "/nonexistent-git-actor-test-home")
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

// ---------------------------------------------------------------------------
// v0.2: init / doctor / uninstall / backfill / detection chain
// ---------------------------------------------------------------------------

#[test]
fn init_detects_agents_and_prints_first_report() {
    let home = home_with_agents();
    let repo = temp_repo("init");
    commit_file(&repo, "a.txt", "a\n", "Human start");
    commit_file(
        &repo,
        "b.txt",
        "b\n",
        "Add feature\n\nCo-Authored-By: Claude <noreply@anthropic.com>",
    );
    commit_file(
        &repo,
        "c.txt",
        "c\n",
        "Add other\n\nCo-Authored-By: Cursor <cursoragent@cursor.com>",
    );

    let out = actor_home(&home, &["init", "--repo", repo.to_str().unwrap()], &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = stdout(&out);
    assert!(text.contains("claude-code (model: claude-sonnet-4-5)"), "{text}");
    assert!(text.contains("cursor (model: gpt-5)"), "{text}");
    assert!(text.contains("copilot"), "{text}");
    assert!(text.contains("aider (model: gpt-5-mini)"), "{text}");
    assert!(text.contains("hook installed"), "{text}");
    // Backfill wow moment: 2 of 3 commits already agent-written.
    assert!(text.contains("66.7% agent-written"), "{text}");
    assert!(text.contains("inferred from Co-Authored-By"), "{text}");

    assert!(repo.join(".git/hooks/prepare-commit-msg").exists());
    let claude_md = std::fs::read_to_string(repo.join("CLAUDE.md")).unwrap();
    assert!(claude_md.contains("git-actor:start"), "{claude_md}");
    let cursor_rule =
        std::fs::read_to_string(repo.join(".cursor/rules/git-actor.mdc")).unwrap();
    assert!(cursor_rule.contains("alwaysApply: true"), "{cursor_rule}");
    assert!(cursor_rule.contains("git-actor:start"), "{cursor_rule}");

    // Idempotent: re-running init doesn't duplicate sections.
    let out = actor_home(&home, &["init", "--repo", repo.to_str().unwrap()], &[]);
    assert!(out.status.success());
    let claude_md = std::fs::read_to_string(repo.join("CLAUDE.md")).unwrap();
    assert_eq!(claude_md.matches("git-actor:start").count(), 1);
}

#[test]
fn init_no_agents_still_works() {
    let home = fake_home("empty");
    let repo = temp_repo("init-none");
    commit_file(&repo, "a.txt", "a\n", "Human only");

    let out = actor_home(&home, &["init", "--repo", repo.to_str().unwrap()], &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = stdout(&out);
    assert!(text.contains("none found yet"), "{text}");
    assert!(text.contains("0.0% agent-written"), "{text}");
    assert!(repo.join(".git/hooks/prepare-commit-msg").exists());
    // No agents detected -> no instruction files polluting the repo.
    assert!(!repo.join("CLAUDE.md").exists());
    assert!(!repo.join(".cursor").exists());
}

#[test]
fn init_preserves_user_content_and_uninstall_is_clean() {
    let home = fake_home("empty2");
    let repo = temp_repo("preserve");
    commit_file(&repo, "a.txt", "a\n", "init");
    std::fs::write(repo.join("CLAUDE.md"), "# My project\n\nKeep me exactly.\n").unwrap();

    let out = actor_home(
        &home,
        &["init", "--repo", repo.to_str().unwrap(), "--rules-all"],
        &[],
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let claude_md = std::fs::read_to_string(repo.join("CLAUDE.md")).unwrap();
    assert!(claude_md.contains("Keep me exactly."), "{claude_md}");
    assert!(claude_md.contains("git-actor:start"), "{claude_md}");
    assert!(repo.join(".cursor/rules/git-actor.mdc").exists());

    let out = actor_home(&home, &["uninstall", "--repo", repo.to_str().unwrap()], &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!repo.join(".git/hooks/prepare-commit-msg").exists());
    // User content restored, our section gone.
    assert_eq!(
        std::fs::read_to_string(repo.join("CLAUDE.md")).unwrap(),
        "# My project\n\nKeep me exactly.\n"
    );
    // File we created wholesale is removed wholesale, dirs tidied.
    assert!(!repo.join(".cursor").exists());

    // Uninstall is idempotent.
    let out = actor_home(&home, &["uninstall", "--repo", repo.to_str().unwrap()], &[]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("Nothing to remove"));
}

#[test]
fn init_not_a_repo_is_friendly() {
    let dir = fake_home("notrepo");
    let out = actor(&["init", "--repo", dir.to_str().unwrap()]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not a git repository"), "{err}");
    assert!(err.contains("git init"), "{err}");
}

#[test]
fn backfill_from_coauthored_by() {
    let repo = temp_repo("backfill");
    commit_file(&repo, "a.txt", "a\n", "Human start");
    commit_file(
        &repo,
        "b.txt",
        "b\n",
        "Claude work\n\nCo-Authored-By: Claude Sonnet 4.5 <noreply@anthropic.com>",
    );
    commit_file(
        &repo,
        "c.txt",
        "c\n",
        "Pair work\n\nCo-Authored-By: Jane Human <jane@example.com>",
    );
    commit_file(
        &repo,
        "d.txt",
        "d\n",
        "Cursor work\n\nCo-Authored-By: Cursor <cursoragent@cursor.com>",
    );

    let out = actor(&["report", "--repo", repo.to_str().unwrap()]);
    let text = stdout(&out);
    assert!(text.contains("50.0% agent-written"), "{text}");
    assert!(text.contains("claude-code: 1"), "{text}");
    assert!(text.contains("cursor: 1"), "{text}");
    assert!(text.contains("claude-sonnet-4.5: 1"), "{text}");
    assert!(text.contains("2 inferred from Co-Authored-By"), "{text}");

    let out = actor(&["export", "--repo", repo.to_str().unwrap()]);
    let rows: Vec<serde_json::Value> = stdout(&out)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let by_subject = |s: &str| rows.iter().find(|r| r["subject"] == s).unwrap();
    let claude = by_subject("Claude work");
    assert_eq!(claude["agent"], "claude-code");
    assert_eq!(claude["model"], "claude-sonnet-4.5");
    assert_eq!(claude["model_source"], "detected");
    assert_eq!(claude["inferred"], true);
    assert_eq!(claude["label"], "positive");
    // Human co-author is not an agent.
    assert_eq!(by_subject("Pair work")["label"], "human");
    assert_eq!(by_subject("Pair work")["inferred"], false);
    assert_eq!(by_subject("Cursor work")["agent"], "cursor");
}

#[test]
fn detection_chain_priority() {
    let home = home_with_agents(); // claude config model: claude-sonnet-4-5
    let empty = fake_home("chain-empty");

    // 1. Co-Authored-By (detected) beats config and env.
    let out = actor_home(
        &home,
        &[
            "stamp",
            "--message",
            "Work\n\nCo-Authored-By: Claude Opus 4.5 <noreply@anthropic.com>",
        ],
        &[("GIT_ACTOR_MODEL", "env-model")],
    );
    let text = stdout(&out);
    assert!(text.contains("Agent: claude-code"), "{text}");
    assert!(text.contains("Model: claude-opus-4.5"), "{text}");
    assert!(text.contains("Model-Source: detected"), "{text}");
    // The original trailer is preserved.
    assert!(text.contains("Co-Authored-By: Claude Opus 4.5"), "{text}");

    // 2. Agent config beats env.
    let out = actor_home(
        &home,
        &["stamp", "--agent", "claude-code", "--message", "Work"],
        &[("GIT_ACTOR_MODEL", "env-model")],
    );
    let text = stdout(&out);
    assert!(text.contains("Model: claude-sonnet-4-5"), "{text}");
    assert!(text.contains("Model-Source: config"), "{text}");

    // 3. Env beats self-reported trailers already in the message.
    let out = actor_home(
        &empty,
        &[
            "stamp",
            "--message",
            "Work\n\nAgent: mate\nModel: trailer-model",
        ],
        &[("GIT_ACTOR_MODEL", "env-model")],
    );
    let text = stdout(&out);
    assert!(text.contains("Model: env-model"), "{text}");
    assert!(text.contains("Model-Source: env"), "{text}");

    // 4. Self-reported trailers are preserved when nothing better exists.
    let out = actor_home(
        &empty,
        &[
            "stamp",
            "--message",
            "Work\n\nAgent: mate\nModel: trailer-model",
        ],
        &[],
    );
    let text = stdout(&out);
    assert!(text.contains("Agent: mate"), "{text}");
    assert!(text.contains("Model: trailer-model"), "{text}");
    assert!(text.contains("Model-Source: self-reported"), "{text}");

    // Copilot co-author trailer is recognised too.
    let out = actor_home(
        &empty,
        &[
            "stamp",
            "--message",
            concat!(
                "Work\n\nCo-Authored-By: Copilot <223556219+Copilot@users.noreply.",
                "github.com>"
            ),
        ],
        &[],
    );
    assert!(stdout(&out).contains("Agent: copilot"), "{}", stdout(&out));

    // Explicit flag is the caller telling us directly.
    let out = actor_home(
        &home,
        &["stamp", "--agent", "mate", "--model", "flag-model", "--message", "Work"],
        &[],
    );
    let text = stdout(&out);
    assert!(text.contains("Model: flag-model"), "{text}");
    assert!(text.contains("Model-Source: self-reported"), "{text}");
}

#[test]
fn hook_stamps_coauthored_without_env() {
    let home = home_with_agents();
    let repo = temp_repo("hook-coauthor");
    commit_file(&repo, "a.txt", "a\n", "init");
    let out = actor_home(&home, &["init", "--repo", repo.to_str().unwrap(), "--no-rules"], &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let hook = repo.join(".git/hooks/prepare-commit-msg");
    let msg = repo.join("msg.txt");
    std::fs::write(
        &msg,
        "Agent work\n\nCo-Authored-By: Claude <noreply@anthropic.com>\n",
    )
    .unwrap();
    let out = Command::new(&hook)
        .arg(&msg)
        .env("HOME", &home)
        .env_remove("GIT_ACTOR_AGENT")
        .env_remove("GIT_ACTOR_MODEL")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(&msg).unwrap();
    assert!(text.contains("Agent: claude-code"), "{text}");
    // Model filled from Claude Code's own config, labelled as such.
    assert!(text.contains("Model: claude-sonnet-4-5"), "{text}");
    assert!(text.contains("Model-Source: config"), "{text}");
}

#[test]
fn doctor_reports_problems_then_health() {
    let home = home_with_agents();
    let repo = temp_repo("doctor");
    commit_file(&repo, "a.txt", "a\n", "init");

    // Before init: hook missing is a problem, with a fix.
    let out = actor_home(&home, &["doctor", "--repo", repo.to_str().unwrap()], &[]);
    assert!(!out.status.success());
    let text = stdout(&out);
    assert!(text.contains("hook not installed"), "{text}");
    assert!(text.contains("fix: run `git-actor init`"), "{text}");

    let out = actor_home(&home, &["init", "--repo", repo.to_str().unwrap()], &[]);
    assert!(out.status.success());

    let out = actor_home(&home, &["doctor", "--repo", repo.to_str().unwrap()], &[]);
    assert!(
        out.status.success(),
        "{}\n{}",
        stdout(&out),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = stdout(&out);
    assert!(text.contains("hook installed"), "{text}");
    assert!(text.contains("claude-code"), "{text}");
    assert!(text.contains("doctor:"), "{text}");
}

// ---------------------------------------------------------------------------
// v0.3: MCP server, config merge, pending stamp, session join
// ---------------------------------------------------------------------------

/// Drive `git-actor mcp` over stdio exactly as an MCP client would:
/// newline-delimited JSON-RPC in, one response line per request out.
fn mcp_exchange(repo: &Path, home: &Path, requests: &[serde_json::Value]) -> Vec<serde_json::Value> {
    use std::io::Write;
    let mut child = Command::new(bin())
        .args(["mcp", "--repo", repo.to_str().unwrap()])
        .env("HOME", home)
        .env_remove("GIT_ACTOR_AGENT")
        .env_remove("GIT_ACTOR_MODEL")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for request in requests {
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "mcp server failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn rpc(id: u64, method: &str, params: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn tool_call(id: u64, name: &str, arguments: serde_json::Value) -> serde_json::Value {
    rpc(id, "tools/call", serde_json::json!({"name": name, "arguments": arguments}))
}

#[test]
fn mcp_protocol_stamp_session_and_hook() {
    let home = fake_home("mcp");
    let repo = temp_repo("mcp");
    commit_file(&repo, "a.txt", "a\n", "init");

    let responses = mcp_exchange(
        &repo,
        &home,
        &[
            rpc(1, "initialize", serde_json::json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "cursor", "version": "1.0"}
            })),
            // Notification: must not produce a response.
            serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            rpc(2, "tools/list", serde_json::json!({})),
            tool_call(3, "stamp_commit", serde_json::json!({
                "agent": "cursor",
                "model": "gpt-5",
                "session": "sess-mcp",
                "human_reviewer": "nikos",
                "message": "Add thing"
            })),
            tool_call(4, "record_session", serde_json::json!({
                "agent": "cursor",
                "model": "gpt-5",
                "session": "sess-mcp",
                "prompt_summary": "Add the thing Nikos asked for",
                "files_touched": ["thing.rs"]
            })),
            tool_call(5, "report", serde_json::json!({})),
            tool_call(6, "who_am_i", serde_json::json!({})),
            rpc(7, "ping", serde_json::json!({})),
            tool_call(8, "nope", serde_json::json!({})),
            rpc(9, "resources/list", serde_json::json!({})),
        ],
    );
    // 9 requests with ids, 1 notification -> exactly 9 responses.
    assert_eq!(responses.len(), 9, "{responses:?}");
    let by_id = |id: u64| responses.iter().find(|r| r["id"] == id).unwrap();

    let init = by_id(1);
    assert_eq!(init["result"]["serverInfo"]["name"], "git-actor");
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");

    let tools = by_id(2)["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["stamp_commit", "record_session", "report", "who_am_i"]);

    let stamp = by_id(3);
    assert_eq!(stamp["result"]["isError"], false);
    let structured = &stamp["result"]["structuredContent"];
    assert_eq!(structured["model_source"], "mcp");
    let stamped = structured["stamped_message"].as_str().unwrap();
    assert!(stamped.contains("Agent: cursor"), "{stamped}");
    assert!(stamped.contains("Model: gpt-5"), "{stamped}");
    assert!(stamped.contains("Model-Source: mcp"), "{stamped}");
    assert!(stamped.contains("Session: sess-mcp"), "{stamped}");

    // Pending stamp recorded for the hook.
    let pending_path = repo.join(".git/actor/pending.json");
    let pending: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&pending_path).unwrap()).unwrap();
    assert_eq!(pending["agent"], "cursor");
    assert_eq!(pending["model"], "gpt-5");
    assert_eq!(pending["model_source"], "mcp");

    // Session summary appended, summary-only.
    let sessions = std::fs::read_to_string(repo.join(".git/actor/sessions.jsonl")).unwrap();
    let session: serde_json::Value = serde_json::from_str(sessions.trim()).unwrap();
    assert_eq!(session["session"], "sess-mcp");
    assert_eq!(session["prompt_summary"], "Add the thing Nikos asked for");
    assert_eq!(session["files_touched"][0], "thing.rs");

    assert_eq!(by_id(5)["result"]["structuredContent"]["total_commits"], 1);
    assert!(by_id(6)["result"]["structuredContent"]["detected_agents"].is_array());
    assert_eq!(by_id(7)["result"], serde_json::json!({}));
    // Unknown tool: tool-level error, not a protocol crash.
    assert_eq!(by_id(8)["result"]["isError"], true);
    // Unknown method: JSON-RPC error.
    assert_eq!(by_id(9)["error"]["code"], -32601);

    // The hook applies the pending stamp to the next commit, then clears it.
    // (Installed here, after the MCP exchange: the sandbox git wrapper
    // quarantines hook dirs when git itself runs.)
    let out = actor(&["install-hook", "--repo", repo.to_str().unwrap()]);
    assert!(out.status.success());
    let hook = repo.join(".git/hooks/prepare-commit-msg");
    let msg = repo.join("msg.txt");
    std::fs::write(&msg, "Add thing\n").unwrap();
    let out = Command::new(&hook)
        .arg(&msg)
        .env("HOME", &home)
        .env_remove("GIT_ACTOR_AGENT")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = std::fs::read_to_string(&msg).unwrap();
    assert!(text.contains("Agent: cursor"), "{text}");
    assert!(text.contains("Model-Source: mcp"), "{text}");
    assert!(text.contains("Human-Reviewer: nikos"), "{text}");
    assert!(!pending_path.exists(), "pending stamp must be cleared after use");

    // Next commit is human again: no env, no pending, untouched.
    std::fs::write(&msg, "Human work\n").unwrap();
    let out = Command::new(&hook)
        .arg(&msg)
        .env("HOME", &home)
        .env_remove("GIT_ACTOR_AGENT")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(std::fs::read_to_string(&msg).unwrap(), "Human work\n");
}

#[test]
fn mcp_stamp_validates_identity() {
    let home = fake_home("mcp-validate");
    let repo = temp_repo("mcp-validate");
    commit_file(&repo, "a.txt", "a\n", "init");
    let responses = mcp_exchange(
        &repo,
        &home,
        &[
            // Missing model.
            tool_call(1, "stamp_commit", serde_json::json!({"agent": "cursor"})),
            // Trailer injection attempt via newline.
            tool_call(2, "stamp_commit", serde_json::json!({
                "agent": "cursor", "model": "gpt-5\nAgent: someone-else"
            })),
        ],
    );
    assert_eq!(responses[0]["result"]["isError"], true);
    assert_eq!(responses[1]["result"]["isError"], true);
    assert!(!repo.join(".git/actor/pending.json").exists());
}

#[test]
fn init_merges_mcp_configs_and_uninstall_removes_only_ours() {
    let home = home_with_agents();
    let repo = temp_repo("mcp-config");
    commit_file(&repo, "a.txt", "a\n", "init");

    // Existing Cursor config with another server + extra key: merge, keep both.
    std::fs::create_dir_all(repo.join(".cursor")).unwrap();
    std::fs::write(
        repo.join(".cursor/mcp.json"),
        r#"{"mcpServers": {"other": {"command": "other-server", "args": []}}, "custom": true}"#,
    )
    .unwrap();
    // VS Code config with a JSONC comment: must be left untouched, not clobbered.
    std::fs::create_dir_all(repo.join(".vscode")).unwrap();
    let vscode_original = "{\n  // my servers\n  \"servers\": {}\n}\n";
    std::fs::write(repo.join(".vscode/mcp.json"), vscode_original).unwrap();

    let out = actor_home(&home, &["init", "--repo", repo.to_str().unwrap()], &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = stdout(&out);
    assert!(text.contains("MCP server merged into .cursor/mcp.json"), "{text}");
    assert!(text.contains("MCP server configured for Claude Code"), "{text}");
    assert!(text.contains("left untouched"), "{text}");

    let cursor: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join(".cursor/mcp.json")).unwrap())
            .unwrap();
    assert_eq!(cursor["mcpServers"]["other"]["command"], "other-server");
    assert_eq!(cursor["custom"], true);
    let ours = &cursor["mcpServers"]["git-actor"];
    assert_eq!(ours["args"][0], "mcp");
    assert_eq!(ours["args"][1], "--repo");
    assert_eq!(ours["args"][2], "${workspaceFolder}");
    assert!(
        Path::new(ours["command"].as_str().unwrap()).exists(),
        "init writes this binary's absolute path: {ours}"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join(".vscode/mcp.json")).unwrap(),
        vscode_original
    );
    let claude: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(claude["mcpServers"]["git-actor"]["args"][0], "mcp");
    assert_eq!(
        claude["mcpServers"]["git-actor"]["args"][2],
        "${CLAUDE_PROJECT_DIR:-.}"
    );

    // Idempotent re-run.
    let out = actor_home(&home, &["init", "--repo", repo.to_str().unwrap()], &[]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("already up to date: .cursor/mcp.json"));

    // Doctor sees the configs (VS Code JSONC is a warning, not a failure).
    let out = actor_home(&home, &["doctor", "--repo", repo.to_str().unwrap()], &[]);
    assert!(out.status.success(), "{}", stdout(&out));
    assert!(stdout(&out).contains("MCP server configured for Cursor"), "{}", stdout(&out));

    // Uninstall removes only our entries.
    let out = actor_home(&home, &["uninstall", "--repo", repo.to_str().unwrap()], &[]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let cursor: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join(".cursor/mcp.json")).unwrap())
            .unwrap();
    assert_eq!(cursor["mcpServers"]["other"]["command"], "other-server");
    assert!(cursor["mcpServers"].get("git-actor").is_none());
    assert_eq!(cursor["custom"], true);
    // File init created wholesale is removed wholesale.
    assert!(!repo.join(".mcp.json").exists());
    // JSONC file never touched.
    assert_eq!(
        std::fs::read_to_string(repo.join(".vscode/mcp.json")).unwrap(),
        vscode_original
    );
}

#[test]
fn init_mcp_flags() {
    let home = fake_home("mcp-flags");
    let repo = temp_repo("mcp-flags");
    commit_file(&repo, "a.txt", "a\n", "init");

    // No agents detected + --no-mcp: no configs at all.
    let out = actor_home(
        &home,
        &["init", "--repo", repo.to_str().unwrap(), "--no-mcp"],
        &[],
    );
    assert!(out.status.success());
    assert!(!repo.join(".cursor/mcp.json").exists());
    assert!(!repo.join(".vscode/mcp.json").exists());
    assert!(!repo.join(".mcp.json").exists());

    // --mcp-all writes all three, VS Code in its "servers" shape.
    let out = actor_home(
        &home,
        &["init", "--repo", repo.to_str().unwrap(), "--mcp-all"],
        &[],
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(repo.join(".cursor/mcp.json").exists());
    assert!(repo.join(".mcp.json").exists());
    let vscode: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join(".vscode/mcp.json")).unwrap())
            .unwrap();
    assert_eq!(vscode["servers"]["git-actor"]["type"], "stdio");
    assert_eq!(vscode["servers"]["git-actor"]["args"][0], "mcp");
    assert_eq!(vscode["servers"]["git-actor"]["args"][2], "${workspaceFolder}");
}

#[test]
fn export_joins_recorded_session() {
    let home = fake_home("export-join");
    let repo = temp_repo("export-join");
    commit_file(&repo, "a.txt", "a\n", "Human start");
    // stamped() uses session sess-1.
    commit_file(
        &repo,
        "parser.rs",
        "fn parse() {}\n",
        &stamped("Add parser", "mate", "claude-x"),
    );

    let responses = mcp_exchange(
        &repo,
        &home,
        &[tool_call(1, "record_session", serde_json::json!({
            "agent": "mate",
            "model": "claude-x",
            "session": "sess-1",
            "prompt_summary": "Write a parser for the config format",
            "files_touched": ["parser.rs"]
        }))],
    );
    assert_eq!(responses[0]["result"]["isError"], false);

    let out = actor(&["export", "--repo", repo.to_str().unwrap()]);
    assert!(out.status.success());
    let rows: Vec<serde_json::Value> = stdout(&out)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let by_subject = |s: &str| rows.iter().find(|r| r["subject"] == s).unwrap();
    let agent_row = by_subject("Add parser");
    assert_eq!(agent_row["prompt_summary"], "Write a parser for the config format");
    assert_eq!(agent_row["session_files_touched"][0], "parser.rs");
    assert_eq!(agent_row["label"], "positive");
    // No session recorded for the human commit: explicit nulls.
    assert!(by_subject("Human start")["prompt_summary"].is_null());
    assert!(by_subject("Human start")["session_files_touched"].is_null());
}

/// The JSON data block of a generated HTML report.
fn html_data(html: &str) -> serde_json::Value {
    let start = html.find(r#"type="application/json">"#).unwrap() + 24;
    let end = start + html[start..].find("</script>").unwrap();
    serde_json::from_str(&html[start..end]).unwrap()
}

#[test]
fn report_html_is_self_contained_and_anonymous() {
    let repo = scenario_repo();
    let file = fake_home("html").join("report.html");
    let out = actor(&[
        "report",
        "--repo",
        repo.to_str().unwrap(),
        "--html",
        file.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert!(stdout(&out).is_empty());

    let html = std::fs::read_to_string(&file).unwrap();
    assert!(!html.contains("__DATA__") && !html.contains("__REPO__"));
    assert!(!html.contains("nikos@example.com"));
    assert!(!html.contains("src=") && !html.contains("<link"));

    let data = html_data(&html);
    let rows = data["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    let agents: Vec<_> = rows.iter().filter(|r| !r[1].is_null()).collect();
    assert_eq!(agents.len(), 3);
    assert_eq!(agents.iter().filter(|r| !r[4].is_null()).count(), 1);
    assert_eq!(agents.iter().filter(|r| r[5] == true).count(), 1);
    assert!(agents.iter().all(|r| r[7] == "sess-1"));
}

#[test]
fn report_html_escapes_trailer_values() {
    let repo = temp_repo("html-escape");
    let evil = "</script><script>alert(1)</script>";
    commit_file(
        &repo,
        "a.txt",
        "a",
        &format!("Add a\n\nAgent: mate\nModel: {evil}"),
    );
    let file = fake_home("html-escape").join("report.html");
    let out = actor(&[
        "report",
        "--repo",
        repo.to_str().unwrap(),
        "--html",
        file.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let html = std::fs::read_to_string(&file).unwrap();
    assert!(!html.contains("alert(1)</script>"));
    assert_eq!(html_data(&html)["rows"][0][6], evil);
}

#[test]
fn report_html_empty_repo_writes_nothing() {
    let repo = temp_repo("html-empty");
    let file = fake_home("html-empty").join("report.html");
    let out = actor(&[
        "report",
        "--repo",
        repo.to_str().unwrap(),
        "--html",
        file.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("No commits yet"));
    assert!(!file.exists());
}

/// Run real git with the hook active, as Claude Code in session `session`.
fn git_as_claude(repo: &Path, session: &str, args: &[&str], envs: &[(&str, &str)]) {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(args)
        .env("HOME", "/nonexistent-git-actor-test-home")
        .env("CLAUDE_CODE_SESSION_ID", session)
        .env("GIT_EDITOR", "true")
        .env_remove("GIT_ACTOR_AGENT")
        .env_remove("GIT_ACTOR_MODEL")
        .env_remove("GIT_ACTOR_SESSION")
        .env_remove("GIT_ACTOR_NO_SESSION");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn message(repo: &Path, rev: &str) -> String {
    git(repo, &["log", "-1", "--format=%B", rev])
}

const CLAUDE_MESSAGE: &str = "Agent work\n\nCo-Authored-By: Claude <noreply@anthropic.com>";

fn hooked_repo(name: &str) -> PathBuf {
    let repo = temp_repo(name);
    commit_file(&repo, "base.txt", "base\n", "init");
    let out = actor(&["install-hook", "--repo", repo.to_str().unwrap()]);
    assert!(out.status.success());
    repo
}

fn claude_commit(repo: &Path, session: &str, file: &str, msg: &str, envs: &[(&str, &str)]) {
    std::fs::write(repo.join(file), file).unwrap();
    git(repo, &["add", file]);
    git_as_claude(repo, session, &["commit", "-q", "-m", msg], envs);
}

#[test]
fn hook_fills_claude_code_session() {
    let repo = hooked_repo("session");
    claude_commit(&repo, "sess-a", "a.txt", CLAUDE_MESSAGE, &[]);
    assert!(message(&repo, "HEAD").contains("Session: sess-a"));

    // An explicit session wins.
    let explicit = [("GIT_ACTOR_SESSION", "mine")];
    claude_commit(&repo, "sess-a", "b.txt", CLAUDE_MESSAGE, &explicit);
    assert!(message(&repo, "HEAD").contains("Session: mine"));

    // Opt-out, a human commit, another agent, and an unsafe value.
    let opt_out = [("GIT_ACTOR_NO_SESSION", "1")];
    claude_commit(&repo, "sess-a", "c.txt", CLAUDE_MESSAGE, &opt_out);
    assert!(!message(&repo, "HEAD").contains("Session:"));
    claude_commit(&repo, "sess-a", "d.txt", "Human work", &[]);
    assert_eq!(message(&repo, "HEAD"), "Human work");
    let other = [("GIT_ACTOR_AGENT", "mate")];
    claude_commit(&repo, "sess-a", "e.txt", "Other agent", &other);
    assert!(!message(&repo, "HEAD").contains("Session:"));
    claude_commit(&repo, "x\nAgent: evil", "f.txt", CLAUDE_MESSAGE, &[]);
    assert!(!message(&repo, "HEAD").contains("evil"));
}

#[test]
fn hook_does_not_claim_replayed_commits() {
    let repo = hooked_repo("session-replay");
    git(&repo, &["switch", "-q", "-c", "work"]);
    claude_commit(&repo, "sess-a", "a.txt", CLAUDE_MESSAGE, &[]);
    // As if written before the session was recorded.
    let hook = repo.join(".git/hooks/prepare-commit-msg");
    std::fs::rename(&hook, repo.join("hook.off")).unwrap();
    commit_file(&repo, "b.txt", "b\n", CLAUDE_MESSAGE);
    std::fs::rename(repo.join("hook.off"), &hook).unwrap();
    git(&repo, &["switch", "-q", "main"]);
    commit_file(&repo, "c.txt", "c\n", "move main");

    git_as_claude(&repo, "sess-b", &["cherry-pick", "work"], &[]);
    assert!(!message(&repo, "HEAD").contains("sess-b"));
    git_as_claude(&repo, "sess-b", &["reset", "-q", "--hard", "HEAD~1"], &[]);

    git_as_claude(&repo, "sess-b", &["rebase", "-q", "main", "work"], &[]);
    assert!(!message(&repo, "HEAD").contains("sess-b"));
    assert!(message(&repo, "HEAD~1").contains("Session: sess-a"));

    git_as_claude(&repo, "sess-b", &["reset", "-q", "--hard", "HEAD~1"], &[]);
    git_as_claude(&repo, "sess-b", &["commit", "-q", "--amend", "--no-edit"], &[]);
    assert!(message(&repo, "HEAD").contains("Session: sess-a"));
}

#[test]
fn hook_reads_the_committing_agents_own_session() {
    let repo = hooked_repo("session-agents");
    // Codex or Copilot launched from Claude Code: every variable is set.
    let envs = [
        ("CODEX_THREAD_ID", "codex-1"),
        ("COPILOT_AGENT_SESSION_ID", "copilot-1"),
    ];
    for (file, coauthor, session) in [
        ("a.txt", "Codex <noreply@openai.com>", "codex-1"),
        ("b.txt", "Copilot <copilot@github.com>", "copilot-1"),
        ("c.txt", "Claude <noreply@anthropic.com>", "claude-1"),
    ] {
        let msg = format!("Agent work\n\nCo-Authored-By: {coauthor}");
        claude_commit(&repo, "claude-1", file, &msg, &envs);
        let text = message(&repo, "HEAD");
        assert!(text.contains(&format!("Session: {session}")), "{text}");
    }
}

/// Commit on day `day` of January 2026.
fn commit_on(repo: &Path, day: u32, file: &str, msg: &str) {
    std::fs::write(repo.join(file), format!("{day} {msg}")).unwrap();
    git(repo, &["add", file]);
    let date = format!("2026-01-{day:02}T12:00:00+00:00");
    git(repo, &["commit", "-q", "-m", msg, "--date", &date]);
}

fn export_rows(repo: &Path, extra: &[&str]) -> Vec<serde_json::Value> {
    let mut args = vec!["export", "--repo", repo.to_str().unwrap()];
    args.extend(extra);
    let out = actor(&args);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    stdout(&out)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn fix_window_repo() -> PathBuf {
    let repo = temp_repo("fix-window");
    commit_on(&repo, 1, "edge.rs", &stamped("Edge", "mate", "claude-x"));
    commit_on(&repo, 1, "late.rs", &stamped("Late", "mate", "claude-x"));
    commit_on(&repo, 2, "human.rs", "Human");
    commit_on(&repo, 15, "edge.rs", "fix: edge after 14 days");
    commit_on(&repo, 16, "late.rs", "fix: late after 15 days");
    commit_on(&repo, 20, "fresh.rs", &stamped("Fresh", "mate", "claude-x"));
    repo
}

#[test]
fn fix_window_limits_needs_fix() {
    let repo = fix_window_repo();
    let find = |rows: &[serde_json::Value], subject: &str| {
        rows.iter().find(|r| r["subject"] == subject).unwrap().clone()
    };

    let rows = export_rows(&repo, &[]);
    let edge = find(&rows, "Edge");
    assert_eq!(edge["label"], "needs_fix");
    assert_eq!(edge["settled"], true);
    let late = find(&rows, "Late");
    assert_eq!(late["label"], "positive");
    assert_eq!(late["settled"], true);
    assert_eq!(late["fixup_commits"].as_array().unwrap().len(), 0);
    assert_eq!(late["days_to_first_fix"], 15.0);
    let fresh = find(&rows, "Fresh");
    assert_eq!(fresh["label"], "positive");
    assert_eq!(fresh["settled"], false);
    assert!(fresh["days_to_first_fix"].is_null());

    for window in ["15", "0"] {
        let rows = export_rows(&repo, &["--fix-window", window]);
        assert_eq!(find(&rows, "Late")["label"], "needs_fix");
    }
}

#[test]
fn report_compares_agent_and_human_fix_rate() {
    let repo = fix_window_repo();
    let path = repo.to_str().unwrap();
    let out = actor(&["report", "--repo", path, "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["outcomes"]["positive"], 2);
    assert_eq!(v["outcomes"]["needs_fix"], 1);
    assert_eq!(v["outcomes"]["unsettled"], 1);
    assert_eq!(v["fix_rate"]["window_days"], 14);
    assert_eq!(v["fix_rate"]["agent_percent"], 50.0);
    assert_eq!(v["fix_rate"]["human_percent"], 0.0);

    let text = stdout(&actor(&["report", "--repo", path]));
    assert!(text.contains("A fix counts for 14 days. 1 positive may still change."), "{text}");
    assert!(text.contains("50.0% of agent commits, 0.0% of human"), "{text}");

    let file = fake_home("window").join("r.html");
    let html = file.to_str().unwrap();
    let out = actor(&["report", "--repo", path, "--html", html, "--fix-window", "0"]);
    assert!(!out.status.success());
    let out = actor(&["report", "--repo", path, "--html", html, "--fix-window", "21"]);
    assert!(out.status.success());
    let data = html_data(&std::fs::read_to_string(&file).unwrap());
    assert_eq!(data["window"], 21);
}

#[test]
fn report_groups_by_session() {
    let repo = temp_repo("sessions");
    let msg = |subject: &str, agent: &str, session: &str| {
        format!("{subject}\n\nAgent: {agent}\nModel: m\nSession: {session}")
    };
    commit_on(&repo, 1, "a.rs", &msg("A", "mate", "one"));
    commit_on(&repo, 2, "b.rs", &msg("B", "mate", "two"));
    commit_on(&repo, 3, "c.rs", &msg("C", "mate", "one"));
    commit_on(&repo, 4, "d.rs", &msg("D", "cursor", "two"));
    commit_on(&repo, 5, "e.rs", "Agent: mate"); // no session
    commit_on(&repo, 6, "f.rs", "Human\n\nSession: stray");
    commit_on(&repo, 7, "a.rs", "fix: a");

    let path = repo.to_str().unwrap();
    let out = actor(&["report", "--repo", path, "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["session_count"], 3);
    assert_eq!(v["commits_with_session"], 4);
    let sessions = v["sessions"].as_array().unwrap();
    let keys: Vec<_> = sessions
        .iter()
        .map(|s| format!("{}/{}", s["agent"].as_str().unwrap(), s["session"].as_str().unwrap()))
        .collect();
    assert_eq!(keys, ["cursor/two", "mate/one", "mate/two"]);
    assert_eq!(sessions[1]["commits"], 2);
    assert_eq!(sessions[1]["needs_fix"], 1);

    let text = stdout(&actor(&["report", "--repo", path]));
    assert!(text.contains("Sessions: 3, named by 4 of 5 agent commits."), "{text}");
    assert!(text.contains("2026-01-03  mate  one: 2 commits, +10 / -0, 1 fixed, 0 reverted"), "{text}");
}

#[test]
fn human_coauthors_are_not_agents() {
    let repo = temp_repo("human-coauthors");
    for (file, coauthor) in [
        ("a.txt", "Maria <123+maria@users.noreply.github.com>"),
        ("b.txt", "Jane <jane@google.com>"),
        ("c.txt", "Sam <sam@openai.com>"),
        ("d.txt", "Ana <ana@anthropic.com>"),
        ("e.txt", "Copilot <175728472+Copilot@users.noreply.github.com>"),
        ("f.txt", "Codex <noreply@openai.com>"),
        ("g.txt", "gemini-code-assist[bot] <1+gemini-code-assist[bot]@users.noreply.github.com>"),
        ("h.txt", "Claude <noreply@anthropic.com>"),
    ] {
        commit_file(&repo, file, file, &format!("{file}\n\nCo-authored-by: {coauthor}"));
    }
    let agents: Vec<_> = export_rows(&repo, &[])
        .iter()
        .map(|r| r["agent"].as_str().unwrap_or("human").to_string())
        .collect();
    assert_eq!(
        agents,
        ["human", "human", "human", "human", "copilot", "codex", "gemini", "claude-code"]
    );
}

fn check(repo: &Path, range: &str, extra: &[&str]) -> (bool, String, String) {
    let mut args = vec!["check", "--repo", repo.to_str().unwrap(), "--range", range];
    args.extend(extra);
    let out = actor(&args);
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.success(), stdout(&out), err)
}

#[test]
fn check_fails_only_on_unidentified_agent_commits() {
    let repo = temp_repo("check");
    commit_file(&repo, "a.txt", "a", CLAUDE_MESSAGE); // before the range
    git(&repo, &["tag", "base"]);
    commit_file(&repo, "b.txt", "b", "Human work");
    commit_file(&repo, "c.txt", "c", &stamped("Full", "mate", "claude-x"));
    let (ok, text, _) = check(&repo, "base..HEAD", &[]);
    assert!(ok, "{text}");
    assert!(text.contains("1 agent commit, 1 without an agent trailer"), "{text}");

    commit_file(
        &repo,
        "d.txt",
        "d",
        "Partial \u{1b}[31mred\n\nCo-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>",
    );
    let (ok, text, err) = check(&repo, "base..HEAD", &[]);
    assert!(!ok);
    assert!(text.contains("claude-code, missing: Session, Human-Reviewer"), "{text}");
    assert!(!text.contains("Full"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text}");
    assert!(err.contains("1 of 2 agent commits lack required identity"), "{err}");
    assert!(check(&repo, "base..HEAD", &["--require", "model"]).0);

    let (ok, text, _) = check(&repo, "base..HEAD", &["--json", "--require", "model,session"]);
    assert!(!ok);
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["passed"], false);
    assert_eq!(v["agent_commits"], 2);
    assert_eq!(v["untagged_commits"], 1);
    assert_eq!(v["failures"].as_array().unwrap().len(), 1);
    assert_eq!(v["failures"][0]["missing"], serde_json::json!(["Session"]));

    // Nothing in range is a pass.
    assert!(check(&repo, "HEAD..HEAD", &[]).0);
}

#[test]
fn check_does_not_pass_on_a_range_it_cannot_read() {
    let repo = temp_repo("check-range");
    commit_file(&repo, "a.txt", "a", "init");
    git(&repo, &["switch", "-q", "-c", "work"]);
    commit_file(&repo, "b.txt", "b", CLAUDE_MESSAGE);

    // What actions/checkout gives by default: one commit, no base branch.
    let clone = fake_home("shallow").join("clone");
    let url = format!("file://{}", repo.display());
    git(&repo, &["clone", "-q", "--depth", "1", "-b", "work", &url, clone.to_str().unwrap()]);
    for range in ["origin/main..HEAD", "nope", "--all"] {
        let range = format!("--range={range}");
        let out = actor(&["check", "--repo", clone.to_str().unwrap(), &range]);
        assert!(!out.status.success(), "{range}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("fetch-depth: 0"), "{err}");
    }
}

#[test]
fn check_advice_works_with_the_hook_installed() {
    let repo = hooked_repo("check-advice");
    git(&repo, &["tag", "base"]);
    let msg = "Work\n\nCo-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>";
    claude_commit(&repo, "sess-a", "a.txt", msg, &[]);
    let (ok, text, _) = check(&repo, "base..HEAD", &[]);
    assert!(!ok);
    assert!(text.contains("missing: Human-Reviewer"), "{text}");

    let trailer = "Human-Reviewer: nikos";
    git_as_claude(&repo, "sess-b", &["commit", "-q", "--amend", "--no-edit", "--trailer", trailer], &[]);
    let (ok, text, _) = check(&repo, "base..HEAD", &[]);
    assert!(ok, "{text}");
    assert!(message(&repo, "HEAD").contains("Session: sess-a"));
}
