//! git.actor — identity and attribution for AI-generated commits.
//!
//! AI agents commit code. Who's the actor?
//!
//! git.actor stamps commits with trailers naming the agent, model, session
//! and human reviewer behind a change, then turns `git log` into two things:
//!
//!   1. a report  — how much of this repo was written by agents, and by which;
//!   2. a dataset — one JSONL row per commit, labelled by what happened next
//!      (survived / reverted / needed a fix). Every repo is already a
//!      labelled dataset of what agents got right and wrong; git.actor makes
//!      the labels explicit, so they can feed evaluation and re-training.
//!
//! Identity can also come from the environment (what the hook uses):
//!     GIT_ACTOR_AGENT, GIT_ACTOR_MODEL, GIT_ACTOR_SESSION, GIT_ACTOR_HUMAN

use clap::{Parser, Subcommand};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Trailer keys, in the order written.
const TRAILER_KEYS: [&str; 5] = [
    "Agent",
    "Model",
    "Session",
    "Human-Reviewer",
    "Actor-Version",
];

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

#[derive(Parser)]
#[command(
    name = "git-actor",
    version,
    about = "Identity and attribution for AI-generated commits."
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Append identity trailers to a message
    Stamp {
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        session: Option<String>,
        /// Human reviewer
        #[arg(long)]
        human: Option<String>,
        /// Commit message (default: read stdin)
        #[arg(long)]
        message: Option<String>,
    },
    /// Install prepare-commit-msg hook into a repo
    InstallHook {
        #[arg(long, default_value = ".")]
        repo: String,
        /// Back up and replace an existing foreign hook
        #[arg(long)]
        force: bool,
    },
    /// Who wrote this repo, and how did it fare?
    Report {
        #[arg(long, default_value = ".")]
        repo: String,
        /// Git rev range, e.g. origin/main..HEAD
        #[arg(long)]
        range: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Labelled JSONL dataset, one row per commit
    Export {
        #[arg(long, default_value = ".")]
        repo: String,
        /// Git rev range, e.g. origin/main..HEAD
        #[arg(long)]
        range: Option<String>,
        /// Write to file (default stdout)
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Internal: invoked by the installed prepare-commit-msg hook.
    #[command(hide = true)]
    StampHook {
        /// Path to the commit message file git passes to the hook
        msg_file: String,
    },
}

// ---------------------------------------------------------------------------
// Trailer handling
// ---------------------------------------------------------------------------

/// If `line` is a git.actor trailer, return (canonical key, value).
fn parse_trailer_line(line: &str) -> Option<(&'static str, String)> {
    let line = line.trim();
    let (key, value) = line.split_once(':')?;
    let key = key.trim();
    TRAILER_KEYS
        .iter()
        .find(|k| k.eq_ignore_ascii_case(key))
        .map(|k| (*k, value.trim().to_string()))
}

fn parse_trailers(message: &str) -> HashMap<&'static str, String> {
    let mut found = HashMap::new();
    for line in message.lines() {
        if let Some((k, v)) = parse_trailer_line(line) {
            found.insert(k, v);
        }
    }
    found
}

#[derive(Default)]
struct Identity {
    agent: Option<String>,
    model: Option<String>,
    session: Option<String>,
    human: Option<String>,
}

impl Identity {
    /// Merge CLI flags over environment variables.
    fn from_flags(
        agent: Option<String>,
        model: Option<String>,
        session: Option<String>,
        human: Option<String>,
    ) -> Self {
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Identity {
            agent: agent.or_else(|| env("GIT_ACTOR_AGENT")),
            model: model.or_else(|| env("GIT_ACTOR_MODEL")),
            session: session.or_else(|| env("GIT_ACTOR_SESSION")),
            human: human.or_else(|| env("GIT_ACTOR_HUMAN")),
        }
    }
}

/// Return `message` with git.actor trailers appended. Idempotent: existing
/// git.actor trailers are removed first, so re-stamping never duplicates
/// them. Fields left as None are omitted (except Actor-Version, always
/// written).
fn stamp_message(message: &str, ident: &Identity) -> String {
    let values: [(&str, Option<&str>); 5] = [
        ("Agent", ident.agent.as_deref()),
        ("Model", ident.model.as_deref()),
        ("Session", ident.session.as_deref()),
        ("Human-Reviewer", ident.human.as_deref()),
        ("Actor-Version", Some(VERSION)),
    ];
    let mut body: Vec<&str> = message
        .trim_end_matches('\n')
        .lines()
        .filter(|line| parse_trailer_line(line).is_none())
        .collect();
    while body.last().is_some_and(|l| l.trim().is_empty()) {
        body.pop();
    }
    let trailers: Vec<String> = values
        .iter()
        .filter_map(|(k, v)| v.map(|v| format!("{k}: {v}")))
        .collect();
    let mut parts: Vec<String> = Vec::new();
    if !body.is_empty() {
        parts.push(body.join("\n"));
    }
    parts.push(trailers.join("\n"));
    parts.join("\n\n") + "\n"
}

// ---------------------------------------------------------------------------
// Reading a repo
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Commit {
    sha: String,
    author: String,
    author_email: String,
    date: String,
    subject: String,
    message: String,
    agent: Option<String>,
    model: Option<String>,
    session: Option<String>,
    reviewer: Option<String>,
    #[allow(dead_code)]
    actor_version: Option<String>,
    is_agent_commit: bool,
    files: Vec<String>,
    insertions: u64,
    deletions: u64,
    reverted_by: Option<String>,
    is_revert: bool,
    fixup_commits: Vec<String>,
    survived: bool,
    label: String,
}

fn git(repo: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Commits oldest-first, trailers parsed, outcome signals attached.
fn load_commits(repo: &str, rev_range: Option<&str>) -> Result<Vec<Commit>, String> {
    let mut args = vec![
        "log",
        "--reverse",
        "--no-merges",
        "--pretty=format:%H%x1f%an%x1f%ae%x1f%aI%x1f%B%x1e",
    ];
    if let Some(r) = rev_range {
        args.push(r);
    }
    let raw = git(repo, &args)?;

    let mut commits = Vec::new();
    for record in raw.split('\x1e') {
        let record = record.trim_matches('\n');
        if record.trim().is_empty() {
            continue;
        }
        let mut fields = record.splitn(5, '\x1f');
        let (Some(sha), Some(author), Some(email), Some(date), Some(message)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        let trailers = parse_trailers(message);
        let get = |k: &str| trailers.get(k).cloned();
        commits.push(Commit {
            sha: sha.trim().to_string(),
            author: author.to_string(),
            author_email: email.to_string(),
            date: date.to_string(),
            subject: message
                .trim()
                .lines()
                .next()
                .unwrap_or("")
                .to_string(),
            message: message.trim().to_string(),
            is_agent_commit: get("Agent").is_some(),
            agent: get("Agent"),
            model: get("Model"),
            session: get("Session"),
            reviewer: get("Human-Reviewer"),
            actor_version: get("Actor-Version"),
            files: Vec::new(),
            insertions: 0,
            deletions: 0,
            reverted_by: None,
            is_revert: false,
            fixup_commits: Vec::new(),
            survived: true,
            label: String::new(),
        });
    }

    attach_file_stats(repo, &mut commits, rev_range)?;
    attach_outcomes(&mut commits);
    Ok(commits)
}

/// One `git log --numstat` pass: files touched + line counts per commit.
fn attach_file_stats(
    repo: &str,
    commits: &mut [Commit],
    rev_range: Option<&str>,
) -> Result<(), String> {
    let mut args = vec![
        "log",
        "--reverse",
        "--no-merges",
        "--numstat",
        "--pretty=format:%H",
    ];
    if let Some(r) = rev_range {
        args.push(r);
    }
    let raw = git(repo, &args)?;
    let index: HashMap<String, usize> = commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.sha.clone(), i))
        .collect();
    let mut current: Option<usize> = None;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.len() == 40 && line.chars().all(|c| c.is_ascii_hexdigit()) {
            current = index.get(line).copied();
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        let (Some(i), 3) = (current, parts.len()) else {
            continue;
        };
        commits[i].files.push(parts[2].to_string());
        if let Ok(n) = parts[0].parse::<u64>() {
            commits[i].insertions += n;
        }
        if let Ok(n) = parts[1].parse::<u64>() {
            commits[i].deletions += n;
        }
    }
    Ok(())
}

/// "This reverts commit <sha>" (case-insensitive) -> target sha prefix.
fn revert_target(message: &str) -> Option<String> {
    let lower = message.to_lowercase();
    let needle = "this reverts commit ";
    let start = lower.find(needle)? + needle.len();
    let sha: String = lower[start..]
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .take(40)
        .collect();
    (sha.len() >= 7).then_some(sha)
}

/// fix / hotfix / bugfix subject prefix, e.g. `fix:`, `fix(parser):`, `fix x`.
fn is_fix_subject(subject: &str) -> bool {
    let lower = subject.to_lowercase();
    ["fix", "hotfix", "bugfix"].iter().any(|prefix| {
        lower.strip_prefix(prefix).is_some_and(|rest| {
            rest.chars()
                .next()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
        })
    })
}

/// Label each commit by what happened to it afterwards:
/// reverted / fixup (heuristic) / survived, and the retraining label —
/// "negative" if reverted, "needs_fix" if a fixup followed, "positive" if
/// an agent commit survived clean, "human" for unstamped commits.
fn attach_outcomes(commits: &mut [Commit]) {
    for i in 0..commits.len() {
        if let Some(target) = revert_target(&commits[i].message.clone()) {
            commits[i].is_revert = true;
            let reverter = commits[i].sha.clone();
            for c in commits.iter_mut() {
                if c.sha.starts_with(&target)
                    || target.starts_with(&c.sha[..target.len().min(c.sha.len())])
                {
                    c.reverted_by = Some(reverter.clone());
                    break;
                }
            }
        }
    }

    for i in 0..commits.len() {
        if commits[i].is_revert || commits[i].files.is_empty() {
            continue;
        }
        let files = commits[i].files.clone();
        let mut fixups = Vec::new();
        for later in &commits[i + 1..] {
            if later.is_revert {
                continue;
            }
            if is_fix_subject(&later.subject)
                && later.files.iter().any(|f| files.contains(f))
            {
                fixups.push(later.sha.clone());
            }
        }
        commits[i].fixup_commits = fixups;
    }

    for c in commits.iter_mut() {
        c.survived = c.reverted_by.is_none();
        c.label = if !c.is_agent_commit {
            "human"
        } else if !c.survived {
            "negative"
        } else if !c.fixup_commits.is_empty() {
            "needs_fix"
        } else {
            "positive"
        }
        .to_string();
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn cmd_stamp(
    agent: Option<String>,
    model: Option<String>,
    session: Option<String>,
    human: Option<String>,
    message: Option<String>,
) -> Result<(), String> {
    let message = match message {
        Some(m) => m,
        None => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| e.to_string())?;
            buf
        }
    };
    let ident = Identity::from_flags(agent, model, session, human);
    print!("{}", stamp_message(&message, &ident));
    Ok(())
}

fn cmd_stamp_hook(msg_file: &str) -> Result<(), String> {
    if std::env::var("GIT_ACTOR_AGENT").map_or(true, |v| v.is_empty()) {
        return Ok(()); // a human commit — leave it alone
    }
    let message = std::fs::read_to_string(msg_file).map_err(|e| e.to_string())?;
    let ident = Identity::from_flags(None, None, None, None);
    std::fs::write(msg_file, stamp_message(&message, &ident)).map_err(|e| e.to_string())
}

fn cmd_install_hook(repo: &str, force: bool) -> Result<(), String> {
    // Resolve .git directly when possible (repo root / worktree gitfile);
    // fall back to `git rev-parse` for subdirectories.
    let dot_git = Path::new(repo).join(".git");
    let git_dir: PathBuf = if dot_git.is_dir() {
        std::fs::canonicalize(&dot_git).map_err(|e| e.to_string())?
    } else if dot_git.is_file() {
        let content = std::fs::read_to_string(&dot_git).map_err(|e| e.to_string())?;
        let target = content
            .trim()
            .strip_prefix("gitdir:")
            .map(str::trim)
            .ok_or("unrecognised .git file")?;
        let target = Path::new(target);
        if target.is_absolute() {
            target.to_path_buf()
        } else {
            std::fs::canonicalize(repo)
                .map_err(|e| e.to_string())?
                .join(target)
        }
    } else {
        let git_dir = git(repo, &["rev-parse", "--git-dir"])?;
        let git_dir = git_dir.trim();
        if Path::new(git_dir).is_absolute() {
            PathBuf::from(git_dir)
        } else {
            std::fs::canonicalize(repo)
                .map_err(|e| e.to_string())?
                .join(git_dir)
        }
    };
    let hooks_dir = git_dir.join("hooks");
    std::fs::create_dir_all(&hooks_dir).map_err(|e| e.to_string())?;
    let hook_path = hooks_dir.join("prepare-commit-msg");

    if hook_path.exists() {
        let existing = std::fs::read_to_string(&hook_path).unwrap_or_default();
        if !existing.contains("git.actor") {
            if !force {
                return Err(format!(
                    "{} already exists and isn't ours. \
                     Re-run with --force to back it up and replace it.",
                    hook_path.display()
                ));
            }
            let backup = hook_path.with_extension("bak");
            // prepare-commit-msg has no extension; with_extension gives
            // prepare-commit-msg.bak as intended.
            std::fs::rename(&hook_path, &backup).map_err(|e| e.to_string())?;
            println!("backed up existing hook to {}", backup.display());
        }
    }

    // The hook delegates to this binary (absolute path captured now), so
    // stamping logic lives in exactly one place. Re-run install-hook if
    // you move the binary.
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let hook = format!(
        "#!/bin/sh\n\
         # git.actor prepare-commit-msg hook — stamps agent identity trailers.\n\
         # Set GIT_ACTOR_AGENT / GIT_ACTOR_MODEL / GIT_ACTOR_SESSION / GIT_ACTOR_HUMAN\n\
         # in the agent's environment; human commits (no env) pass through untouched.\n\
         exec \"{}\" stamp-hook \"$1\"\n",
        exe.display()
    );
    std::fs::write(&hook_path, hook).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook_path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    println!("installed git.actor hook: {}", hook_path.display());
    println!(
        "agents stamp commits by setting GIT_ACTOR_AGENT (and optionally \
         GIT_ACTOR_MODEL / GIT_ACTOR_SESSION / GIT_ACTOR_HUMAN)"
    );
    Ok(())
}

/// Count occurrences preserving first-seen order, sorted by count desc
/// (stable, matching the Python Counter behaviour).
fn counter<'a>(items: impl Iterator<Item = &'a str>) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for item in items {
        match counts.iter_mut().find(|(k, _)| k == item) {
            Some((_, n)) => *n += 1,
            None => counts.push((item.to_string(), 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    counts
}

#[derive(Serialize)]
struct Report {
    total_commits: usize,
    agent_commits: usize,
    human_commits: usize,
    agent_percent: f64,
    per_agent: serde_json::Map<String, serde_json::Value>,
    per_model: serde_json::Map<String, serde_json::Value>,
    per_reviewer: serde_json::Map<String, serde_json::Value>,
    agent_insertions: u64,
    agent_deletions: u64,
    outcomes: Outcomes,
}

#[derive(Serialize)]
struct Outcomes {
    positive: usize,
    needs_fix: usize,
    negative: usize,
}

fn to_map(counts: &[(String, usize)]) -> serde_json::Map<String, serde_json::Value> {
    counts
        .iter()
        .map(|(k, n)| (k.clone(), serde_json::Value::from(*n)))
        .collect()
}

fn build_report(commits: &[Commit]) -> (Report, Vec<(String, usize)>, Vec<(String, usize)>, Vec<(String, usize)>) {
    let total = commits.len();
    let agent: Vec<&Commit> = commits.iter().filter(|c| c.is_agent_commit).collect();
    let per_agent = counter(agent.iter().filter_map(|c| c.agent.as_deref()));
    let per_model = counter(
        agent
            .iter()
            .map(|c| c.model.as_deref().unwrap_or("(unspecified)")),
    );
    let per_reviewer = counter(agent.iter().filter_map(|c| c.reviewer.as_deref()));
    let label_count = |label: &str| agent.iter().filter(|c| c.label == label).count();
    let percent = if total > 0 {
        (1000.0 * agent.len() as f64 / total as f64).round() / 10.0
    } else {
        0.0
    };
    let report = Report {
        total_commits: total,
        agent_commits: agent.len(),
        human_commits: total - agent.len(),
        agent_percent: percent,
        per_agent: to_map(&per_agent),
        per_model: to_map(&per_model),
        per_reviewer: to_map(&per_reviewer),
        agent_insertions: agent.iter().map(|c| c.insertions).sum(),
        agent_deletions: agent.iter().map(|c| c.deletions).sum(),
        outcomes: Outcomes {
            positive: label_count("positive"),
            needs_fix: label_count("needs_fix"),
            negative: label_count("negative"),
        },
    };
    (report, per_agent, per_model, per_reviewer)
}

fn format_report(
    report: &Report,
    per_agent: &[(String, usize)],
    per_model: &[(String, usize)],
    per_reviewer: &[(String, usize)],
) -> String {
    let mut lines = vec![
        "git.actor report — AI agents commit code. Who's the actor?".to_string(),
        "=".repeat(58),
        format!(
            "Commits: {}  ({} agent, {} human, {:.1}% agent-written)",
            report.total_commits,
            report.agent_commits,
            report.human_commits,
            report.agent_percent
        ),
        format!(
            "Agent lines: +{} / -{}",
            report.agent_insertions, report.agent_deletions
        ),
        String::new(),
        "Per agent:".to_string(),
    ];
    for (name, n) in per_agent {
        lines.push(format!("  {name}: {n}"));
    }
    lines.push("Per model:".to_string());
    for (name, n) in per_model {
        lines.push(format!("  {name}: {n}"));
    }
    if !per_reviewer.is_empty() {
        lines.push("Human reviewers:".to_string());
        for (name, n) in per_reviewer {
            lines.push(format!("  {name}: {n}"));
        }
    }
    let o = &report.outcomes;
    lines.extend([
        String::new(),
        "What happened to agent commits (the retraining signal):".to_string(),
        format!("  survived clean (positive):  {}", o.positive),
        format!("  needed a fix (needs_fix):   {}", o.needs_fix),
        format!("  reverted (negative):        {}", o.negative),
        String::new(),
        "Run `git-actor export` for the labelled JSONL dataset.".to_string(),
    ]);
    lines.join("\n")
}

fn cmd_report(repo: &str, range: Option<&str>, json: bool) -> Result<(), String> {
    let commits = load_commits(repo, range)?;
    let (report, per_agent, per_model, per_reviewer) = build_report(&commits);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "{}",
            format_report(&report, &per_agent, &per_model, &per_reviewer)
        );
    }
    Ok(())
}

#[derive(Serialize)]
struct ExportRow<'a> {
    sha: &'a str,
    author: &'a str,
    author_email: &'a str,
    date: &'a str,
    subject: &'a str,
    agent: Option<&'a str>,
    model: Option<&'a str>,
    session: Option<&'a str>,
    reviewer: Option<&'a str>,
    is_agent_commit: bool,
    files_changed: &'a [String],
    insertions: u64,
    deletions: u64,
    survived: bool,
    reverted_by: Option<&'a str>,
    is_revert: bool,
    fixup_commits: &'a [String],
    label: &'a str,
}

fn cmd_export(repo: &str, range: Option<&str>, output: Option<&str>) -> Result<(), String> {
    let commits = load_commits(repo, range)?;
    let mut buf = String::new();
    for c in &commits {
        let row = ExportRow {
            sha: &c.sha,
            author: &c.author,
            author_email: &c.author_email,
            date: &c.date,
            subject: &c.subject,
            agent: c.agent.as_deref(),
            model: c.model.as_deref(),
            session: c.session.as_deref(),
            reviewer: c.reviewer.as_deref(),
            is_agent_commit: c.is_agent_commit,
            files_changed: &c.files,
            insertions: c.insertions,
            deletions: c.deletions,
            survived: c.survived,
            reverted_by: c.reverted_by.as_deref(),
            is_revert: c.is_revert,
            fixup_commits: &c.fixup_commits,
            label: &c.label,
        };
        buf.push_str(&serde_json::to_string(&row).map_err(|e| e.to_string())?);
        buf.push('\n');
    }
    match output {
        Some(path) => {
            std::fs::write(path, buf).map_err(|e| e.to_string())?;
            eprintln!("wrote {} rows to {path}", commits.len());
        }
        None => {
            std::io::stdout()
                .write_all(buf.as_bytes())
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn run() -> Result<(), String> {
    match Cli::parse().command {
        Cmd::Stamp {
            agent,
            model,
            session,
            human,
            message,
        } => cmd_stamp(agent, model, session, human, message),
        Cmd::InstallHook { repo, force } => cmd_install_hook(&repo, force),
        Cmd::Report { repo, range, json } => cmd_report(&repo, range.as_deref(), json),
        Cmd::Export {
            repo,
            range,
            output,
        } => cmd_export(&repo, range.as_deref(), output.as_deref()),
        Cmd::StampHook { msg_file } => cmd_stamp_hook(&msg_file),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
