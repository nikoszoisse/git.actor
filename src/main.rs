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
//! `git-actor init` is the plug-and-play path: it detects the agents on
//! this machine (Claude Code, Cursor, Copilot, Aider), installs the
//! prepare-commit-msg hook, drops instruction files for the agents it
//! found, backfills attribution from existing `Co-Authored-By:` trailers,
//! and prints your first report — zero configuration.
//!
//! Model identity is resolved through a detection chain, best signal
//! first, and the winning signal is recorded in a `Model-Source:` trailer
//! so dataset consumers can filter by confidence:
//!
//!   1. detected      — parsed from a `Co-Authored-By:` trailer the tool
//!                      itself wrote (e.g. Claude Code)
//!   2. config        — read from the agent's own config on this machine
//!   3. env           — GIT_ACTOR_MODEL in the environment
//!   4. mcp           — the agent introduced itself via the MCP server
//!                      (`git-actor mcp`, used by Cursor / Copilot /
//!                      Claude Code); structured, but still self-reported
//!   5. self-reported — an explicit --model flag or a trailer the agent
//!                      wrote into the message itself
//!
//! `git-actor mcp` runs a Model Context Protocol server over stdio so
//! agents can stamp their next commit (`stamp_commit`), record a session
//! summary (`record_session`, joined into `export` by session id), and
//! read the attribution report (`report` / `who_am_i`). `init` writes the
//! MCP config for Cursor, VS Code/Copilot and Claude Code, merging with
//! whatever servers are already configured.
//!
//! Identity can also come from the environment (what the hook uses):
//!     GIT_ACTOR_AGENT, GIT_ACTOR_MODEL, GIT_ACTOR_SESSION, GIT_ACTOR_HUMAN
//! When no session was given the hook also reads the id Claude Code, Codex
//! and Copilot CLI export themselves; GIT_ACTOR_NO_SESSION=1 turns that off.

use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Days a later fix commit still counts against an earlier commit.
/// Without a limit nearly every old commit on a busy file ends up fixed.
const DEFAULT_FIX_WINDOW: u32 = 14;
const DAY: i64 = 86_400;

/// Trailer keys, in the order written.
const TRAILER_KEYS: [&str; 6] = [
    "Agent",
    "Model",
    "Model-Source",
    "Session",
    "Human-Reviewer",
    "Actor-Version",
];

const RULES_START: &str = "<!-- git-actor:start -->";
const RULES_END: &str = "<!-- git-actor:end -->";

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

#[derive(Parser)]
#[command(
    name = "git-actor",
    version,
    about = "Identity and attribution for AI-generated commits.",
    long_about = "Identity and attribution for AI-generated commits.\n\n\
        AI agents commit code. Who's the actor? git-actor stamps commits \
        with trailers naming the agent, model, session and human reviewer \
        behind a change, reports how much of a repo agents wrote, and \
        exports a labelled JSONL dataset (survived / reverted / needed a \
        fix) for evaluating and re-training agents on your own codebase.",
    after_help = "Quick start:\n  \
        git-actor init            detect agents, install hook, first report\n  \
        git-actor report          who wrote this repo, and how did it fare?\n  \
        git-actor export          labelled JSONL dataset\n  \
        git-actor doctor          check the setup, print fixes\n  \
        git-actor mcp             MCP server for Cursor / Copilot / Claude Code\n\n\
        With the binary on your PATH, `git actor <command>` works too.\n\
        Docs: https://git.actor"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Plug and play: detect agents, install hook + rules, first report
    #[command(long_about = "Plug and play setup, zero configuration.\n\n\
        Detects agents on this machine (Claude Code, Cursor, Copilot, \
        Aider), installs the prepare-commit-msg hook, drops instruction \
        files for the agents it found (CLAUDE.md section, \
        .cursor/rules/git-actor.mdc), backfills attribution from existing \
        Co-Authored-By trailers, and prints your first report.\n\n\
        Safe to re-run: everything it writes is marked and idempotent, \
        and it never overwrites your files. `git-actor uninstall` removes \
        it all cleanly.")]
    Init {
        /// Repository to set up
        #[arg(long, default_value = ".")]
        repo: String,
        /// Back up and replace an existing foreign hook
        #[arg(long)]
        force: bool,
        /// Don't write agent instruction files (CLAUDE.md, Cursor rules)
        #[arg(long)]
        no_rules: bool,
        /// Write instruction files for all supported agents, even ones
        /// not detected on this machine
        #[arg(long)]
        rules_all: bool,
        /// Don't write MCP server config (Cursor / VS Code / Claude Code)
        #[arg(long)]
        no_mcp: bool,
        /// Write MCP config for all supported clients, even ones
        /// not detected on this machine
        #[arg(long)]
        mcp_all: bool,
    },
    /// MCP server over stdio: agents stamp and report themselves
    #[command(long_about = "Model Context Protocol server over stdio \
        (JSON-RPC 2.0, newline-delimited).\n\n\
        Point Cursor (.cursor/mcp.json), VS Code/Copilot \
        (.vscode/mcp.json) or Claude Code (.mcp.json) at \
        `git-actor mcp` — `git-actor init` writes those configs for \
        you, merging with existing servers.\n\n\
        Tools: stamp_commit (agent introduces itself; the hook stamps \
        its next commit, Model-Source: mcp), record_session (session \
        summary joined into `export` by session id), report and \
        who_am_i (attribution stats). The model is still self-reported \
        by the agent — structured, not verified.")]
    Mcp {
        /// Repository the tools operate on
        #[arg(long, default_value = ".")]
        repo: String,
    },
    /// Check the setup and print fixes for anything missing
    Doctor {
        /// Repository to check
        #[arg(long, default_value = ".")]
        repo: String,
    },
    /// Remove the hook and marked rule sections, cleanly
    Uninstall {
        /// Repository to clean up
        #[arg(long, default_value = ".")]
        repo: String,
    },
    /// Append identity trailers to a message
    #[command(long_about = "Append identity trailers to a commit message.\n\n\
        Anything you don't pass is resolved through the detection chain: \
        Co-Authored-By trailer in the message, then the agent's config on \
        this machine, then GIT_ACTOR_* environment variables, then \
        trailers already in the message. The winning signal is recorded \
        as Model-Source so exports can filter by confidence.")]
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
        /// Write the report as one self-contained HTML file
        #[arg(long, value_name = "FILE", conflicts_with = "json")]
        html: Option<String>,
        /// Days a later fix commit counts against a commit (0 = no limit)
        #[arg(long, value_name = "DAYS", default_value_t = DEFAULT_FIX_WINDOW)]
        fix_window: u32,
    },
    /// CI gate: fail if an agent commit does not say who wrote it
    Check {
        #[arg(long, default_value = ".")]
        repo: String,
        /// Git rev range, e.g. origin/main..HEAD
        #[arg(long)]
        range: String,
        /// Trailers every agent commit must have
        #[arg(
            long,
            value_enum,
            value_delimiter = ',',
            default_value = "model,session,reviewer"
        )]
        require: Vec<Field>,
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
        /// Days a later fix commit counts against a commit (0 = no limit)
        #[arg(long, value_name = "DAYS", default_value_t = DEFAULT_FIX_WINDOW)]
        fix_window: u32,
    },
    /// Internal: invoked by the installed prepare-commit-msg hook.
    #[command(hide = true)]
    StampHook {
        /// Path to the commit message file git passes to the hook
        msg_file: String,
    },
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn home_dir() -> Option<PathBuf> {
    env_var("HOME")
        .or_else(|| env_var("USERPROFILE"))
        .map(PathBuf::from)
}

/// Display a path with the home directory shortened to `~`.
fn pretty_path(path: &Path) -> String {
    if let Some(home) = home_dir() {
        if let Ok(rest) = path.strip_prefix(&home) {
            return format!("~/{}", rest.display());
        }
    }
    path.display().to_string()
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Is this JSON file present but unparseable? (For `doctor`.)
fn json_unreadable(path: &Path) -> bool {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<serde_json::Value>(&text).is_err(),
        Err(_) => false,
    }
}

/// Find a model name in a config JSON document. Prefers well-known keys,
/// then any key mentioning "model" (bounded depth). Heuristic by nature —
/// IDE config schemas are not a public API — so callers label the result
/// `config`, never `detected`.
fn find_model_in_json(value: &serde_json::Value, depth: usize) -> Option<String> {
    let obj = value.as_object()?;
    for key in ["model", "defaultModel", "selectedModel", "chatModel", "modelId"] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            if !s.trim().is_empty() {
                return Some(s.trim().to_string());
            }
        }
    }
    if depth == 0 {
        return None;
    }
    for (key, v) in obj {
        if key.to_lowercase().contains("model") {
            if let Some(s) = v.as_str() {
                if !s.trim().is_empty() {
                    return Some(s.trim().to_string());
                }
            }
        }
    }
    for v in obj.values() {
        if let Some(found) = find_model_in_json(v, depth - 1) {
            return Some(found);
        }
    }
    None
}

/// Does any key in this JSON document mention `needle`? (Copilot hints.)
fn json_mentions(value: &serde_json::Value, needle: &str, depth: usize) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    if obj.keys().any(|k| k.to_lowercase().contains(needle)) {
        return true;
    }
    depth > 0 && obj.values().any(|v| json_mentions(v, needle, depth - 1))
}

/// VS Code user settings locations, per OS.
fn vscode_settings_paths(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join(".config/Code/User/settings.json"),
        home.join("Library/Application Support/Code/User/settings.json"),
        home.join("AppData/Roaming/Code/User/settings.json"),
        home.join(".config/Code - Insiders/User/settings.json"),
    ]
}

fn cursor_settings_paths(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join(".config/Cursor/User/settings.json"),
        home.join("Library/Application Support/Cursor/User/settings.json"),
        home.join("AppData/Roaming/Cursor/User/settings.json"),
    ]
}

// ---------------------------------------------------------------------------
// Agent detection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Detected {
    /// Canonical agent name used in trailers, e.g. "claude-code".
    agent: String,
    model: Option<String>,
    /// Where we found it, for display ("~/.claude/settings.json").
    source: String,
    /// Model came from an environment variable, not a config file.
    model_from_env: bool,
}

/// Detect agents installed on this machine / used in this repo.
/// Degrades gracefully: an empty vec just means "none found (yet)".
fn detect_agents(home: Option<&Path>, repo_root: &Path) -> Vec<Detected> {
    let mut found: Vec<Detected> = Vec::new();
    let mut push = |agent: &str, model: Option<String>, source: String, model_from_env: bool| {
        match found.iter_mut().find(|d| d.agent == agent) {
            Some(existing) => {
                if existing.model.is_none() && model.is_some() {
                    existing.model = model;
                    existing.model_from_env = model_from_env;
                }
            }
            None => found.push(Detected {
                agent: agent.to_string(),
                model,
                source,
                model_from_env,
            }),
        }
    };

    if let Some(home) = home {
        // Claude Code: ~/.claude/settings.json may pin a model;
        // ~/.claude.json is its state file. Presence of either = installed.
        let settings = home.join(".claude/settings.json");
        let state = home.join(".claude.json");
        if settings.exists() || state.exists() || home.join(".claude").is_dir() {
            let model = read_json(&settings)
                .and_then(|v| find_model_in_json(&v, 2))
                .or_else(|| env_var("ANTHROPIC_MODEL"));
            let source = if settings.exists() {
                pretty_path(&settings)
            } else if state.exists() {
                pretty_path(&state)
            } else {
                "~/.claude/".to_string()
            };
            push("claude-code", model, source, false);
        }

        // Cursor: ~/.cursor plus per-OS settings; repo .cursor/ also counts.
        let cursor_home = home.join(".cursor");
        let cursor_settings = cursor_settings_paths(home)
            .into_iter()
            .find(|p| p.exists());
        if cursor_home.is_dir() || cursor_settings.is_some() || repo_root.join(".cursor").is_dir()
        {
            let model = cursor_settings
                .as_ref()
                .and_then(|p| read_json(p))
                .and_then(|v| find_model_in_json(&v, 3));
            let source = if cursor_home.is_dir() {
                "~/.cursor/".to_string()
            } else if let Some(p) = &cursor_settings {
                pretty_path(p)
            } else {
                ".cursor/ (this repo)".to_string()
            };
            push("cursor", model, source, false);
        }

        // Copilot: VS Code extension dir, or copilot keys in settings.
        let ext_dir = home.join(".vscode/extensions");
        let ext_found = std::fs::read_dir(&ext_dir)
            .map(|entries| {
                entries.flatten().any(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .to_lowercase()
                        .contains("copilot")
                })
            })
            .unwrap_or(false);
        let mut copilot_model = None;
        let mut copilot_source = None;
        for settings in vscode_settings_paths(home) {
            if let Some(v) = read_json(&settings) {
                if json_mentions(&v, "copilot", 2) {
                    copilot_model = find_model_in_json(&v, 3);
                    copilot_source = Some(pretty_path(&settings));
                    break;
                }
            }
        }
        if ext_found || copilot_source.is_some() {
            push(
                "copilot",
                copilot_model,
                copilot_source.unwrap_or_else(|| "~/.vscode/extensions/".to_string()),
                false,
            );
        }

        // Aider: ~/.aider.conf.yml (or repo-local), `model:` line.
        for conf in [home.join(".aider.conf.yml"), repo_root.join(".aider.conf.yml")] {
            if conf.exists() {
                let model = std::fs::read_to_string(&conf).ok().and_then(|text| {
                    text.lines().find_map(|line| {
                        let line = line.trim();
                        let value = line.strip_prefix("model:")?.trim();
                        let value = value.split('#').next()?.trim().trim_matches(['"', '\'']);
                        (!value.is_empty()).then(|| value.to_string())
                    })
                });
                push("aider", model, pretty_path(&conf), false);
                break;
            }
        }
        if let Some(model) = env_var("AIDER_MODEL") {
            push("aider", Some(model), "AIDER_MODEL env".to_string(), true);
        }
    }

    // Generic env: whoever set GIT_ACTOR_AGENT told us directly.
    if let Some(agent) = env_var("GIT_ACTOR_AGENT") {
        push(
            &agent.to_lowercase(),
            env_var("GIT_ACTOR_MODEL"),
            "GIT_ACTOR_AGENT env".to_string(),
            true,
        );
    }

    found
}

/// Do these two agent names refer to the same tool?
fn agent_matches(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.to_lowercase()
            .replace([' ', '_'], "-")
            .trim_matches('-')
            .to_string()
    };
    let (a, b) = (norm(a), norm(b));
    if a == b {
        return true;
    }
    let aliases: &[(&str, &[&str])] = &[
        ("claude-code", &["claude", "claudecode", "anthropic-claude"]),
        ("copilot", &["github-copilot", "gh-copilot"]),
        ("cursor", &["cursor-agent", "cursor-ai"]),
        ("aider", &["aider-chat"]),
        ("codex", &["openai-codex", "chatgpt-codex"]),
        ("gemini", &["gemini-cli", "google-gemini"]),
    ];
    aliases.iter().any(|(canonical, names)| {
        (a == *canonical && names.contains(&b.as_str()))
            || (b == *canonical && names.contains(&a.as_str()))
    })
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

/// Attribution inferred from a `Co-Authored-By:` trailer a tool wrote
/// itself — the strongest signal we have (`detected`).
#[derive(Debug, Clone)]
struct CoAuthor {
    agent: String,
    model: Option<String>,
}

/// Known agent co-author identities: (name/email needles, agent).
/// Matched case-insensitively against the whole trailer value. Domains
/// people also have addresses at (github.com, google.com, openai.com) must
/// not be needles: they would turn human co-authors into agents.
const COAUTHOR_PATTERNS: &[(&[&str], &str)] = &[
    (&["claude", "noreply@anthropic.com"], "claude-code"),
    (&["cursor", "cursor.com"], "cursor"),
    (&["copilot"], "copilot"),
    (&["aider"], "aider"),
    (&["codex", "noreply@openai.com"], "codex"),
    (&["gemini"], "gemini"),
    (&["devin", "cognition"], "devin"),
    (&["windsurf", "codeium"], "windsurf"),
    (&["cline"], "cline"),
    (&["cody", "sourcegraph"], "cody"),
    (&["amazon q", "amazonq"], "amazon-q"),
    (&["jules", "google-labs"], "jules"),
    (&["continue", "continue.dev"], "continue"),
];

/// Extract a model hint from a co-author display name, e.g.
/// "Claude Sonnet 4.5" -> "claude-sonnet-4.5", "GPT-5" -> "gpt-5".
/// Returns None when the name carries no model (plain "Claude").
fn model_from_coauthor_name(name: &str, agent: &str) -> Option<String> {
    let name = name.trim();
    let lower = name.to_lowercase();
    // Bare tool names carry no model information.
    let bare = [
        "claude",
        "claude code",
        "cursor",
        "cursor agent",
        "copilot",
        "github copilot",
        "aider",
        "codex",
        "gemini",
        "devin",
        "windsurf",
        "cline",
        "cody",
    ];
    if bare.contains(&lower.as_str()) {
        return None;
    }
    let slug = lower
        .replace([' ', '_'], "-")
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '.')
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    // Only trust slugs that look like model names, not people's names.
    let modelish = slug.contains(char::is_numeric)
        || ["gpt", "claude", "gemini", "sonnet", "opus", "haiku", "o1", "o3", "o4"]
            .iter()
            .any(|n| slug.contains(n));
    (modelish && slug != agent).then_some(slug)
}

/// Parse the first agent `Co-Authored-By:` trailer in a message, if any.
/// Human co-authors are ignored.
fn parse_coauthor(message: &str) -> Option<CoAuthor> {
    for line in message.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("co-authored-by") {
            continue;
        }
        let value = value.trim();
        let lower = value.to_lowercase();
        for (needles, agent) in COAUTHOR_PATTERNS {
            if needles.iter().any(|n| lower.contains(n)) {
                let name = value.split('<').next().unwrap_or(value).trim();
                return Some(CoAuthor {
                    agent: agent.to_string(),
                    model: model_from_coauthor_name(name, agent),
                });
            }
        }
    }
    None
}

#[derive(Default, Debug)]
struct Identity {
    agent: Option<String>,
    model: Option<String>,
    /// detected | config | env | mcp | self-reported
    model_source: Option<String>,
    session: Option<String>,
    human: Option<String>,
}

/// Resolve identity through the detection chain. Explicit flags are the
/// caller telling us directly (self-reported) and win; everything left
/// unset is filled best-signal-first:
///   Co-Authored-By trailer (detected) > agent config (config)
///   > GIT_ACTOR_* env (env) > trailers already in the message
///   (self-reported).
fn resolve_identity(
    agent: Option<String>,
    model: Option<String>,
    session: Option<String>,
    human: Option<String>,
    message: &str,
    repo_root: &Path,
) -> Identity {
    let existing = parse_trailers(message);
    let coauthor = parse_coauthor(message);

    let agent = agent
        .or_else(|| coauthor.as_ref().map(|c| c.agent.clone()))
        .or_else(|| env_var("GIT_ACTOR_AGENT"))
        .or_else(|| existing.get("Agent").cloned());

    let (model, model_source) = if let Some(m) = model {
        (Some(m), Some("self-reported".to_string()))
    } else if let Some(m) = coauthor.as_ref().and_then(|c| c.model.clone()) {
        (Some(m), Some("detected".to_string()))
    } else if let Some(m) = agent.as_deref().and_then(|agent| {
        detect_agents(home_dir().as_deref(), repo_root)
            .into_iter()
            .find(|d| agent_matches(&d.agent, agent) && !d.model_from_env)
            .and_then(|d| d.model)
    }) {
        (Some(m), Some("config".to_string()))
    } else if let Some(m) = env_var("GIT_ACTOR_MODEL") {
        (Some(m), Some("env".to_string()))
    } else if let Some(m) = existing.get("Model").cloned() {
        let source = existing
            .get("Model-Source")
            .filter(|s| {
                ["detected", "config", "env", "mcp", "self-reported"].contains(&s.as_str())
            })
            .cloned()
            .unwrap_or_else(|| "self-reported".to_string());
        (Some(m), Some(source))
    } else {
        (None, None)
    };

    Identity {
        agent,
        model,
        model_source,
        session: session
            .or_else(|| env_var("GIT_ACTOR_SESSION"))
            .or_else(|| existing.get("Session").cloned()),
        human: human
            .or_else(|| env_var("GIT_ACTOR_HUMAN"))
            .or_else(|| existing.get("Human-Reviewer").cloned()),
    }
}

/// Return `message` with git.actor trailers appended. Idempotent: existing
/// git.actor trailers are removed first, so re-stamping never duplicates
/// them. Fields left as None are omitted (except Actor-Version, always
/// written). Other trailers (Co-Authored-By etc.) are preserved.
fn stamp_message(message: &str, ident: &Identity) -> String {
    let values: [(&str, Option<&str>); 6] = [
        ("Agent", ident.agent.as_deref()),
        ("Model", ident.model.as_deref()),
        ("Model-Source", ident.model_source.as_deref()),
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
    /// Author date, epoch seconds.
    timestamp: i64,
    subject: String,
    message: String,
    agent: Option<String>,
    model: Option<String>,
    model_source: Option<String>,
    session: Option<String>,
    reviewer: Option<String>,
    #[allow(dead_code)]
    actor_version: Option<String>,
    is_agent_commit: bool,
    /// Attribution inferred from Co-Authored-By (backfill), not stamped.
    inferred: bool,
    files: Vec<String>,
    insertions: u64,
    deletions: u64,
    reverted_by: Option<String>,
    is_revert: bool,
    /// Fix commits that landed within the fix window.
    fixup_commits: Vec<String>,
    /// Seconds to the first later fix, however long it took.
    first_fix: Option<i64>,
    /// The outcome can no longer change: reverted, fixed, or older than
    /// the fix window.
    settled: bool,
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

/// Top-level directory of the repo containing `repo`, with a friendly
/// error when it isn't a git repository at all.
fn repo_root(repo: &str) -> Result<PathBuf, String> {
    match git(repo, &["rev-parse", "--show-toplevel"]) {
        Ok(top) => Ok(PathBuf::from(top.trim())),
        Err(_) => Err(format!(
            "'{repo}' is not a git repository.\n\
             Run `git init` there first, or cd into a repo and try again."
        )),
    }
}

/// Commits oldest-first, trailers parsed, outcome signals attached.
/// Attribution falls back to Co-Authored-By inference (backfill) so
/// history written before git-actor was installed still counts.
fn load_commits(
    repo: &str,
    rev_range: Option<&str>,
    fix_window: u32,
) -> Result<Vec<Commit>, String> {
    let mut args = vec![
        "log",
        "--reverse",
        "--no-merges",
        "--pretty=format:%H%x1f%an%x1f%ae%x1f%aI%x1f%at%x1f%B%x1e",
    ];
    if let Some(r) = rev_range {
        args.push(r);
    }
    let raw = match git(repo, &args) {
        Ok(raw) => raw,
        // A brand-new repo has no commits yet — that's not an error.
        Err(e)
            if e.contains("does not have any commits")
                || e.contains("unknown revision")
                || e.contains("bad default revision") =>
        {
            return Ok(Vec::new())
        }
        Err(e) => return Err(e),
    };

    let mut commits = Vec::new();
    for record in raw.split('\x1e') {
        let record = record.trim_matches('\n');
        if record.trim().is_empty() {
            continue;
        }
        let mut fields = record.splitn(6, '\x1f');
        let (Some(sha), Some(author), Some(email), Some(date), Some(timestamp), Some(message)) = (
            fields.next(),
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
        let coauthor = if get("Agent").is_none() {
            parse_coauthor(message)
        } else {
            None
        };
        let inferred = coauthor.is_some();
        let agent = get("Agent").or_else(|| coauthor.as_ref().map(|c| c.agent.clone()));
        let model = get("Model").or_else(|| coauthor.as_ref().and_then(|c| c.model.clone()));
        let model_source = get("Model-Source").or_else(|| {
            if inferred && model.is_some() {
                Some("detected".to_string())
            } else {
                None
            }
        });
        commits.push(Commit {
            sha: sha.trim().to_string(),
            author: author.to_string(),
            author_email: email.to_string(),
            date: date.to_string(),
            timestamp: timestamp.parse().unwrap_or(0),
            subject: message.trim().lines().next().unwrap_or("").to_string(),
            message: message.trim().to_string(),
            is_agent_commit: agent.is_some(),
            agent,
            model,
            model_source,
            session: get("Session"),
            reviewer: get("Human-Reviewer"),
            actor_version: get("Actor-Version"),
            inferred,
            files: Vec::new(),
            insertions: 0,
            deletions: 0,
            reverted_by: None,
            is_revert: false,
            fixup_commits: Vec::new(),
            first_fix: None,
            settled: false,
            survived: true,
            label: String::new(),
        });
    }

    attach_file_stats(repo, &mut commits, rev_range)?;
    attach_outcomes(&mut commits, fix_window);
    Ok(commits)
}

/// One `git log --numstat` pass: files touched + line counts per commit.
fn attach_file_stats(
    repo: &str,
    commits: &mut [Commit],
    rev_range: Option<&str>,
) -> Result<(), String> {
    if commits.is_empty() {
        return Ok(());
    }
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
/// "negative" if reverted, "needs_fix" if a fixup followed within
/// `fix_window` days (0 = no limit), "positive" if an agent commit survived
/// clean, "human" for unstamped commits. Age is measured against the newest
/// commit loaded, so the same history always gives the same labels.
fn attach_outcomes(commits: &mut [Commit], fix_window: u32) {
    let window = i64::from(fix_window) * DAY;
    let newest = commits.iter().map(|c| c.timestamp).max().unwrap_or(0);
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
        let written = commits[i].timestamp;
        let mut fixups = Vec::new();
        let mut first_fix: Option<i64> = None;
        for later in &commits[i + 1..] {
            if later.is_revert {
                continue;
            }
            if is_fix_subject(&later.subject) && later.files.iter().any(|f| files.contains(f)) {
                let gap = later.timestamp - written;
                if gap >= 0 {
                    first_fix = Some(first_fix.map_or(gap, |first| first.min(gap)));
                }
                if fix_window == 0 || (0..=window).contains(&gap) {
                    fixups.push(later.sha.clone());
                }
            }
        }
        commits[i].fixup_commits = fixups;
        commits[i].first_fix = first_fix;
    }

    for c in commits.iter_mut() {
        c.survived = c.reverted_by.is_none();
        c.settled = !c.survived
            || !c.fixup_commits.is_empty()
            || (fix_window > 0 && newest - c.timestamp >= window);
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
// Hook
// ---------------------------------------------------------------------------

/// Resolve the .git directory for `repo` (root, worktree gitfile, or
/// subdirectory via rev-parse).
fn git_dir(repo: &str) -> Result<PathBuf, String> {
    let dot_git = Path::new(repo).join(".git");
    if dot_git.is_dir() {
        return std::fs::canonicalize(&dot_git).map_err(|e| e.to_string());
    }
    if dot_git.is_file() {
        let content = std::fs::read_to_string(&dot_git).map_err(|e| e.to_string())?;
        let target = content
            .trim()
            .strip_prefix("gitdir:")
            .map(str::trim)
            .ok_or("unrecognised .git file")?;
        let target = Path::new(target);
        return Ok(if target.is_absolute() {
            target.to_path_buf()
        } else {
            std::fs::canonicalize(repo)
                .map_err(|e| e.to_string())?
                .join(target)
        });
    }
    let git_dir = git(repo, &["rev-parse", "--git-dir"])
        .map_err(|_| format!("'{repo}' is not a git repository.\nRun `git init` there first, or cd into a repo and try again."))?;
    let git_dir = git_dir.trim();
    Ok(if Path::new(git_dir).is_absolute() {
        PathBuf::from(git_dir)
    } else {
        std::fs::canonicalize(repo)
            .map_err(|e| e.to_string())?
            .join(git_dir)
    })
}

fn hook_path(repo: &str) -> Result<PathBuf, String> {
    Ok(git_dir(repo)?.join("hooks/prepare-commit-msg"))
}

fn is_our_hook(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .map(|c| c.contains("git.actor") && c.contains("stamp-hook"))
        .unwrap_or(false)
}

/// Binary path embedded in our hook, if readable.
fn hook_binary(path: &Path) -> Option<PathBuf> {
    let content = std::fs::read_to_string(path).ok()?;
    for line in content.lines() {
        if let Some(rest) = line.trim().strip_prefix("exec \"") {
            if let Some(end) = rest.find('"') {
                return Some(PathBuf::from(&rest[..end]));
            }
        }
    }
    None
}

enum HookOutcome {
    Installed(PathBuf),
    BackedUpAndInstalled(PathBuf, PathBuf),
}

fn install_hook(repo: &str, force: bool) -> Result<HookOutcome, String> {
    let hook = hook_path(repo)?;
    if let Some(parent) = hook.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let mut backup = None;
    if hook.exists() && !is_our_hook(&hook) {
        if !force {
            return Err(format!(
                "{} already exists and isn't ours. \
                 Re-run with --force to back it up and replace it.",
                hook.display()
            ));
        }
        let bak = hook.with_extension("bak");
        // prepare-commit-msg has no extension; with_extension gives
        // prepare-commit-msg.bak as intended.
        std::fs::rename(&hook, &bak).map_err(|e| e.to_string())?;
        backup = Some(bak);
    }

    // The hook delegates to this binary (absolute path captured now), so
    // stamping logic lives in exactly one place. Re-run init if you move
    // the binary; `doctor` will tell you.
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let script = format!(
        "#!/bin/sh\n\
         # git.actor prepare-commit-msg hook — stamps agent identity trailers.\n\
         # Installed by `git-actor init`; remove with `git-actor uninstall`.\n\
         # Agent commits are recognised by a pending MCP stamp\n\
         # (.git/actor/pending.json), GIT_ACTOR_AGENT in the environment, or a\n\
         # Co-Authored-By agent trailer; human commits pass through untouched.\n\
         exec \"{}\" stamp-hook \"$1\"\n",
        exe.display()
    );
    std::fs::write(&hook, script).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    Ok(match backup {
        Some(bak) => HookOutcome::BackedUpAndInstalled(hook, bak),
        None => HookOutcome::Installed(hook),
    })
}

fn cmd_install_hook(repo: &str, force: bool) -> Result<(), String> {
    match install_hook(repo, force)? {
        HookOutcome::Installed(path) => {
            println!("installed git.actor hook: {}", path.display())
        }
        HookOutcome::BackedUpAndInstalled(path, bak) => {
            println!("backed up existing hook to {}", bak.display());
            println!("installed git.actor hook: {}", path.display());
        }
    }
    println!(
        "agents stamp commits by setting GIT_ACTOR_AGENT (and optionally \
         GIT_ACTOR_MODEL / GIT_ACTOR_SESSION / GIT_ACTOR_HUMAN), or via a \
         Co-Authored-By trailer. Tip: `git-actor init` does all of this."
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Actor state in .git/actor/ (pending MCP stamp + session summaries)
// ---------------------------------------------------------------------------

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Identity values end up in commit trailers: single-line, non-empty,
/// or they could inject extra trailers. Reject anything else.
fn validate_value(field: &str, value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if value.contains(['\n', '\r']) {
        return Err(format!("{field} must be a single line"));
    }
    Ok(value.to_string())
}

fn validate_optional(field: &str, value: Option<String>) -> Result<Option<String>, String> {
    value.map(|v| validate_value(field, &v)).transpose()
}

/// A stamp an agent left via MCP `stamp_commit`, waiting for its next
/// commit. The prepare-commit-msg hook applies and clears it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingStamp {
    agent: String,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    human_reviewer: Option<String>,
    /// Always "mcp" for stamps recorded through the MCP server.
    model_source: String,
    recorded_at: u64,
}

impl PendingStamp {
    fn identity(&self) -> Identity {
        Identity {
            agent: Some(self.agent.clone()),
            model: Some(self.model.clone()),
            model_source: Some(self.model_source.clone()),
            session: self.session.clone(),
            human: self.human_reviewer.clone(),
        }
    }
}

/// One MCP `record_session` entry. Privacy by design: a summary the
/// agent chose to share, never the raw prompt or transcript. Lives in
/// .git/actor/sessions.jsonl (not committed) and is joined into
/// `export` rows by session id.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionRecord {
    agent: String,
    model: String,
    session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    files_touched: Vec<String>,
    recorded_at: u64,
}

fn actor_dir(repo: &str) -> Result<PathBuf, String> {
    Ok(git_dir(repo)?.join("actor"))
}

fn write_pending(repo: &str, pending: &PendingStamp) -> Result<PathBuf, String> {
    let dir = actor_dir(repo)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("pending.json");
    // Write-then-rename so the hook never reads a half-written stamp.
    let tmp = dir.join("pending.json.tmp");
    std::fs::write(
        &tmp,
        serde_json::to_string_pretty(pending).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

fn read_pending(path: &Path) -> Option<PendingStamp> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Locate a pending stamp from inside the hook. Git runs hooks with the
/// repo root as cwd and the message file under .git/, but be liberal:
/// check the cwd's git dir, the message file's directory (the git dir,
/// in a real commit), and a .git beside the message file.
fn find_pending(msg_file: &str) -> Option<(PathBuf, PendingStamp)> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = git_dir(".") {
        candidates.push(dir.join("actor/pending.json"));
    }
    let msg_path = Path::new(msg_file);
    if let Some(parent) = msg_path.parent() {
        if !parent.as_os_str().is_empty() {
            candidates.push(parent.join("actor/pending.json"));
            candidates.push(parent.join(".git/actor/pending.json"));
        }
    }
    candidates.dedup();
    candidates
        .into_iter()
        .find_map(|path| read_pending(&path).map(|pending| (path, pending)))
}

fn append_session(repo: &str, record: &SessionRecord) -> Result<PathBuf, String> {
    let dir = actor_dir(repo)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("sessions.jsonl");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    writeln!(
        file,
        "{}",
        serde_json::to_string(record).map_err(|e| e.to_string())?
    )
    .map_err(|e| e.to_string())?;
    Ok(path)
}

/// Session summaries keyed by session id; the latest record wins.
fn load_sessions(repo: &str) -> HashMap<String, SessionRecord> {
    let mut sessions = HashMap::new();
    let Ok(dir) = actor_dir(repo) else {
        return sessions;
    };
    let Ok(text) = std::fs::read_to_string(dir.join("sessions.jsonl")) else {
        return sessions;
    };
    for line in text.lines() {
        if let Ok(record) = serde_json::from_str::<SessionRecord>(line) {
            sessions.insert(record.session.clone(), record);
        }
    }
    sessions
}

// ---------------------------------------------------------------------------
// Agent instruction files (marked sections, never clobber)
// ---------------------------------------------------------------------------

fn rules_section(agent_hint: &str) -> String {
    format!(
        "{RULES_START}\n\
         ## git.actor — stamp your commits\n\n\
         This repo uses [git.actor](https://git.actor) to attribute AI-written \
         commits. When you ({agent_hint}) create a commit:\n\n\
         - Include identity trailers at the end of the commit message, with \
         your **actual** agent and model names — never guess or fabricate them:\n\n\
         ```\n\
         Agent: {agent_hint}\n\
         Model: <the exact model you are running as>\n\
         Session: <session id, only if you know it; the hook fills it in for Claude Code, Codex and Copilot CLI>\n\
         Human-Reviewer: <the human who asked for / reviewed this, if known>\n\
         ```\n\n\
         - If a prepare-commit-msg hook is installed it stamps automatically \
         when `GIT_ACTOR_AGENT` is set in your environment; setting the env \
         vars (`GIT_ACTOR_AGENT`, `GIT_ACTOR_MODEL`, `GIT_ACTOR_SESSION`, \
         `GIT_ACTOR_HUMAN`) is just as good.\n\
         - If the git-actor MCP server is configured, prefer its \
         `stamp_commit` tool before committing (it records your identity \
         for the hook) and `record_session` with a short prompt summary — \
         summary only, never raw prompts or secrets.\n\
         - Human commits stay unstamped. Only stamp work you actually wrote.\n\
         {RULES_END}\n"
    )
}

enum RulesOutcome {
    Created,
    Appended,
    Updated,
    Unchanged,
}

/// Create `path` with `prefix` + marked section, append the section to an
/// existing file, or replace the marked section in place. User content
/// outside the markers is never touched.
fn upsert_rules(path: &Path, prefix: &str, section: &str) -> Result<RulesOutcome, String> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(path, format!("{prefix}{section}")).map_err(|e| e.to_string())?;
        return Ok(RulesOutcome::Created);
    }
    let existing = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    if let Some(start) = existing.find(RULES_START) {
        let Some(end_rel) = existing[start..].find(RULES_END) else {
            return Err(format!(
                "{} has a git-actor start marker but no end marker; \
                 leaving it untouched. Fix the markers and re-run init.",
                path.display()
            ));
        };
        let end = start + end_rel + RULES_END.len();
        let mut updated = String::new();
        updated.push_str(&existing[..start]);
        updated.push_str(section.trim_end_matches('\n'));
        updated.push_str(&existing[end..]);
        if updated == existing {
            return Ok(RulesOutcome::Unchanged);
        }
        std::fs::write(path, updated).map_err(|e| e.to_string())?;
        return Ok(RulesOutcome::Updated);
    }
    let separator = if existing.ends_with("\n\n") || existing.is_empty() {
        ""
    } else if existing.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    std::fs::write(path, format!("{existing}{separator}{section}"))
        .map_err(|e| e.to_string())?;
    Ok(RulesOutcome::Appended)
}

/// Remove the marked section from `path`. Deletes the file if nothing but
/// whitespace remains. Returns true if anything changed.
fn remove_rules(path: &Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let existing = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let Some(start) = existing.find(RULES_START) else {
        return Ok(false);
    };
    let Some(end_rel) = existing[start..].find(RULES_END) else {
        return Err(format!(
            "{} has a git-actor start marker but no end marker; leaving it untouched.",
            path.display()
        ));
    };
    let end = start + end_rel + RULES_END.len();
    let mut kept = String::new();
    kept.push_str(existing[..start].trim_end());
    let rest = existing[end..].trim_start_matches('\n');
    if !rest.trim().is_empty() {
        if !kept.is_empty() {
            kept.push_str("\n\n");
        }
        kept.push_str(rest.trim_end());
    }
    // If all that remains is scaffolding we created (a lone "# CLAUDE.md"
    // heading, or .mdc frontmatter), the file was ours — remove it whole.
    let scaffolding_only = {
        let mut rest = kept.trim();
        if let Some(after) = rest.strip_prefix("---") {
            if let Some(end) = after.find("\n---") {
                rest = after[end + 4..].trim();
            }
        }
        rest.is_empty() || rest == "# CLAUDE.md"
    };
    if scaffolding_only {
        std::fs::remove_file(path).map_err(|e| e.to_string())?;
    } else {
        std::fs::write(path, format!("{kept}\n")).map_err(|e| e.to_string())?;
    }
    Ok(true)
}

fn has_rules(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .map(|c| c.contains(RULES_START) && c.contains(RULES_END))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// MCP client config (merge, never clobber other servers)
// ---------------------------------------------------------------------------

struct McpTarget {
    /// Display label, e.g. "Cursor".
    label: &'static str,
    /// Agent whose detection triggers writing this config.
    agent: &'static str,
    /// Path relative to repo root.
    rel_path: &'static str,
    /// Top-level key holding the server map. Cursor and Claude Code use
    /// "mcpServers"; VS Code uses "servers".
    root_key: &'static str,
    /// VS Code entries carry an explicit transport type.
    typed_stdio: bool,
    /// Workspace variable the client expands in `args`, passed as
    /// `--repo` so the server finds the repo regardless of the working
    /// directory the client spawns it from (not guaranteed to be the
    /// workspace root).
    repo_arg: &'static str,
}

const MCP_TARGETS: [McpTarget; 3] = [
    McpTarget {
        label: "Cursor",
        agent: "cursor",
        rel_path: ".cursor/mcp.json",
        root_key: "mcpServers",
        typed_stdio: false,
        repo_arg: "${workspaceFolder}",
    },
    McpTarget {
        label: "VS Code / Copilot",
        agent: "copilot",
        rel_path: ".vscode/mcp.json",
        root_key: "servers",
        typed_stdio: true,
        repo_arg: "${workspaceFolder}",
    },
    McpTarget {
        label: "Claude Code",
        agent: "claude-code",
        rel_path: ".mcp.json",
        root_key: "mcpServers",
        typed_stdio: false,
        repo_arg: "${CLAUDE_PROJECT_DIR:-.}",
    },
];

/// The server entry init writes. The command is this binary's absolute
/// path so it works immediately, PATH or not — swap it for plain
/// `git-actor` before committing the config for a team.
fn mcp_server_entry(target: &McpTarget) -> serde_json::Value {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "git-actor".to_string());
    let mut entry = serde_json::Map::new();
    if target.typed_stdio {
        entry.insert("type".to_string(), serde_json::json!("stdio"));
    }
    entry.insert("command".to_string(), serde_json::json!(exe));
    entry.insert(
        "args".to_string(),
        serde_json::json!(["mcp", "--repo", target.repo_arg]),
    );
    serde_json::Value::Object(entry)
}

enum McpOutcome {
    Created,
    Updated,
    Unchanged,
}

/// Merge our `git-actor` entry into an MCP config file, preserving every
/// other server and key. A file that isn't valid JSON (e.g. JSONC with
/// comments, which VS Code allows) is left untouched with an error the
/// caller can surface — never clobbered.
fn upsert_mcp_config(path: &Path, target: &McpTarget) -> Result<McpOutcome, String> {
    let entry = mcp_server_entry(target);
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut servers = serde_json::Map::new();
        servers.insert("git-actor".to_string(), entry);
        let mut root = serde_json::Map::new();
        root.insert(target.root_key.to_string(), serde_json::Value::Object(servers));
        let text = serde_json::to_string_pretty(&serde_json::Value::Object(root))
            .map_err(|e| e.to_string())?;
        std::fs::write(path, text + "\n").map_err(|e| e.to_string())?;
        return Ok(McpOutcome::Created);
    }

    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut root: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
        format!(
            "{} isn't valid JSON (comments?), so it was left untouched. \
             Add a \"git-actor\" MCP server manually: command `git-actor`, args [\"mcp\"].",
            path.display()
        )
    })?;
    let root_obj = root.as_object_mut().ok_or_else(|| {
        format!("{} doesn't contain a JSON object; left untouched.", path.display())
    })?;
    let servers = root_obj
        .entry(target.root_key.to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    let servers_obj = servers.as_object_mut().ok_or_else(|| {
        format!(
            "\"{}\" in {} isn't an object; left untouched.",
            target.root_key,
            path.display()
        )
    })?;
    if servers_obj.get("git-actor") == Some(&entry) {
        return Ok(McpOutcome::Unchanged);
    }
    servers_obj.insert("git-actor".to_string(), entry);
    let text = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    std::fs::write(path, text + "\n").map_err(|e| e.to_string())?;
    Ok(McpOutcome::Updated)
}

/// Remove only our entry. Deletes the file if nothing else remains,
/// preserves other servers/keys. Returns true if anything changed.
fn remove_mcp_config(path: &Path, target: &McpTarget) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut root: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => {
            return Err(format!(
                "{} isn't valid JSON; left untouched. Remove the \"git-actor\" server manually if present.",
                path.display()
            ))
        }
    };
    let Some(root_obj) = root.as_object_mut() else {
        return Ok(false);
    };
    let removed = root_obj
        .get_mut(target.root_key)
        .and_then(|s| s.as_object_mut())
        .map(|servers| servers.remove("git-actor").is_some())
        .unwrap_or(false);
    if !removed {
        return Ok(false);
    }
    // Drop the server map if we emptied it, then the file if it's empty.
    let servers_empty = root_obj
        .get(target.root_key)
        .and_then(|s| s.as_object())
        .is_some_and(|s| s.is_empty());
    if servers_empty {
        root_obj.remove(target.root_key);
    }
    if root_obj.is_empty() {
        std::fs::remove_file(path).map_err(|e| e.to_string())?;
    } else {
        let text = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
        std::fs::write(path, text + "\n").map_err(|e| e.to_string())?;
    }
    Ok(true)
}

fn mcp_config_command(path: &Path, target: &McpTarget) -> Option<String> {
    let root = read_json(path)?;
    root.get(target.root_key)?
        .get("git-actor")?
        .get("command")?
        .as_str()
        .map(str::to_string)
}

// ---------------------------------------------------------------------------
// init / doctor / uninstall
// ---------------------------------------------------------------------------

fn cmd_init(
    repo: &str,
    force: bool,
    no_rules: bool,
    rules_all: bool,
    no_mcp: bool,
    mcp_all: bool,
) -> Result<(), String> {
    let root = repo_root(repo)?;
    let detected = detect_agents(home_dir().as_deref(), &root);
    // Read history up front for the backfill report.
    let commits = load_commits(repo, None, DEFAULT_FIX_WINDOW)?;

    println!("git.actor init — AI agents commit code. Who's the actor?");
    println!();
    println!("Agents detected on this machine:");
    if detected.is_empty() {
        println!("  · none found yet — that's fine, the hook still works via");
        println!("    GIT_ACTOR_AGENT or Co-Authored-By trailers, and detection");
        println!("    picks agents up as you install them.");
    }
    for d in &detected {
        match &d.model {
            Some(model) => println!("  ✓ {} (model: {}) — {}", d.agent, model, d.source),
            None => println!("  ✓ {} — {}", d.agent, d.source),
        }
    }
    println!();

    // Hook. A foreign hook is a warning, not a failure: init should still
    // deliver the report, and tell the user exactly how to proceed.
    match install_hook(repo, force) {
        Ok(HookOutcome::Installed(path)) => {
            println!("✓ hook installed: {}", pretty_path(&path))
        }
        Ok(HookOutcome::BackedUpAndInstalled(path, bak)) => {
            println!("✓ hook installed: {}", pretty_path(&path));
            println!("  (previous hook backed up to {})", pretty_path(&bak));
        }
        Err(e) => {
            println!("⚠ hook not installed: {e}");
            println!("  Everything else still works; re-run with --force when ready.");
        }
    }

    // Instruction files, for detected agents (or all, with --rules-all).
    if !no_rules {
        let wants = |agent: &str, file_exists: bool| {
            rules_all
                || file_exists
                || detected.iter().any(|d| agent_matches(&d.agent, agent))
        };
        let mut wrote: Vec<PathBuf> = Vec::new();
        let claude_md = root.join("CLAUDE.md");
        if wants("claude-code", claude_md.exists()) {
            match upsert_rules(&claude_md, "# CLAUDE.md\n\n", &rules_section("claude-code")) {
                Ok(outcome) => {
                    let verb = match outcome {
                        RulesOutcome::Created => "created",
                        RulesOutcome::Appended => "section added to",
                        RulesOutcome::Updated => "section updated in",
                        RulesOutcome::Unchanged => "already up to date:",
                    };
                    println!("✓ {verb} CLAUDE.md");
                    if !matches!(outcome, RulesOutcome::Unchanged) {
                        wrote.push(claude_md);
                    }
                }
                Err(e) => println!("⚠ {e}"),
            }
        }
        let cursor_rule = root.join(".cursor/rules/git-actor.mdc");
        if wants("cursor", cursor_rule.exists()) {
            let prefix = "---\ndescription: Stamp AI commits with git.actor identity trailers\nalwaysApply: true\n---\n\n";
            match upsert_rules(&cursor_rule, prefix, &rules_section("cursor")) {
                Ok(outcome) => {
                    let verb = match outcome {
                        RulesOutcome::Created => "created",
                        RulesOutcome::Appended => "section added to",
                        RulesOutcome::Updated => "section updated in",
                        RulesOutcome::Unchanged => "already up to date:",
                    };
                    println!("✓ {verb} .cursor/rules/git-actor.mdc");
                    if !matches!(outcome, RulesOutcome::Unchanged) {
                        wrote.push(cursor_rule);
                    }
                }
                Err(e) => println!("⚠ {e}"),
            }
        }
        if !wrote.is_empty() {
            let names: Vec<String> = wrote
                .iter()
                .map(|p| {
                    p.strip_prefix(&root)
                        .unwrap_or(p)
                        .display()
                        .to_string()
                })
                .collect();
            println!(
                "  Commit them so your team (and their agents) get it too: git add {}",
                names.join(" ")
            );
        }
    }
    // MCP config, for detected clients (or all, with --mcp-all), merged
    // into whatever servers are already configured. This is how Cursor
    // and Copilot agents introduce themselves instead of being guessed.
    if !no_mcp {
        for target in &MCP_TARGETS {
            let path = root.join(target.rel_path);
            let wants = mcp_all
                || path.exists()
                || detected.iter().any(|d| agent_matches(&d.agent, target.agent));
            if !wants {
                continue;
            }
            match upsert_mcp_config(&path, target) {
                Ok(McpOutcome::Created) => {
                    println!("✓ MCP server configured for {}: {}", target.label, target.rel_path)
                }
                Ok(McpOutcome::Updated) => {
                    println!("✓ MCP server merged into {} ({})", target.rel_path, target.label)
                }
                Ok(McpOutcome::Unchanged) => {
                    println!("✓ MCP config already up to date: {}", target.rel_path)
                }
                Err(e) => println!("⚠ {e}"),
            }
        }
    }
    println!();

    // Backfill + first report: the wow moment.
    if commits.is_empty() {
        println!("No commits yet — your first agent commit will be stamped");
        println!("automatically. Run `git-actor report` any time.");
    } else {
        let (report, per_agent, per_model, per_reviewer) = build_report(&commits, DEFAULT_FIX_WINDOW);
        println!(
            "{}",
            format_report(
                &report,
                &per_agent,
                &per_model,
                &per_reviewer,
                &session_stats(&commits),
            )
        );
        println!();
        println!("Next: `git-actor export` for the labelled dataset,");
        println!("`git-actor doctor` to check the setup, `git-actor uninstall` to remove it.");
    }
    Ok(())
}

fn cmd_doctor(repo: &str) -> Result<(), String> {
    let mut problems = 0usize;
    let mut warnings = 0usize;
    let ok = |label: String| println!("  ✓ {label}");
    let mut warn = |label: String, fix: &str| {
        warnings += 1;
        println!("  ⚠ {label}\n      fix: {fix}");
    };
    let mut problem = |label: String, fix: &str| {
        problems += 1;
        println!("  ✗ {label}\n      fix: {fix}");
    };

    println!("git.actor doctor");
    // Capture hook state first (filesystem only where possible).
    let hook_state = hook_path(repo).map(|hook| {
        let exists = hook.exists();
        let ours = exists && is_our_hook(&hook);
        let binary = if ours { hook_binary(&hook) } else { None };
        #[cfg(unix)]
        let executable = {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(&hook)
                .map(|m| m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        };
        #[cfg(not(unix))]
        let executable = true;
        (exists, ours, binary, executable)
    });
    let root = match repo_root(repo) {
        Ok(root) => {
            ok(format!("git repository: {}", root.display()));
            root
        }
        Err(e) => {
            println!("  ✗ {e}");
            return Err("doctor found 1 problem".to_string());
        }
    };

    // Hook.
    match hook_state {
        Ok((true, true, binary, executable)) => {
            match binary {
                Some(bin) if bin.exists() => {
                    ok(format!("hook installed, binary found: {}", bin.display()))
                }
                Some(bin) => problem(
                    format!("hook points at missing binary: {}", bin.display()),
                    "re-run `git-actor init` (did the binary move?)",
                ),
                None => warn(
                    "hook is ours but its binary path couldn't be read".to_string(),
                    "re-run `git-actor init`",
                ),
            }
            if !executable {
                problem(
                    "hook is not executable".to_string(),
                    "chmod +x .git/hooks/prepare-commit-msg, or re-run `git-actor init`",
                );
            }
        }
        Ok((true, false, _, _)) => problem(
            "a foreign prepare-commit-msg hook is installed".to_string(),
            "run `git-actor init --force` to back it up and replace it",
        ),
        Ok(_) => problem(
            "hook not installed".to_string(),
            "run `git-actor init`",
        ),
        Err(e) => problem(format!("couldn't locate hooks: {e}"), "run `git-actor init`"),
    }

    // Agents + config readability.
    let detected = detect_agents(home_dir().as_deref(), &root);
    if detected.is_empty() {
        warn(
            "no agents detected on this machine".to_string(),
            "install Claude Code / Cursor / Copilot / Aider, or set GIT_ACTOR_AGENT in your agent's environment",
        );
    } else {
        for d in &detected {
            match &d.model {
                Some(model) => ok(format!("agent {} (model: {}) via {}", d.agent, model, d.source)),
                None => warn(
                    format!("agent {} found via {}, but no model in its config", d.agent, d.source),
                    "pin a model in the agent's settings, or set GIT_ACTOR_MODEL; stamps will say Model-Source: env/self-reported until then",
                ),
            }
        }
    }
    if let Some(home) = home_dir() {
        let mut configs = vec![home.join(".claude/settings.json"), home.join(".claude.json")];
        configs.extend(cursor_settings_paths(&home));
        configs.extend(vscode_settings_paths(&home));
        for config in configs {
            if config.exists() && json_unreadable(&config) {
                warn(
                    format!("config isn't valid JSON: {}", pretty_path(&config)),
                    "fix the JSON so git-actor can read the selected model",
                );
            }
        }
    }

    // Instruction files.
    let claude_md = root.join("CLAUDE.md");
    let cursor_rule = root.join(".cursor/rules/git-actor.mdc");
    let claude_detected = detected.iter().any(|d| agent_matches(&d.agent, "claude-code"));
    let cursor_detected = detected.iter().any(|d| agent_matches(&d.agent, "cursor"));
    if claude_detected && !has_rules(&claude_md) {
        warn(
            "Claude Code detected but CLAUDE.md has no git-actor section".to_string(),
            "run `git-actor init`",
        );
    }
    if cursor_detected && !has_rules(&cursor_rule) {
        warn(
            "Cursor detected but .cursor/rules/git-actor.mdc is missing".to_string(),
            "run `git-actor init`",
        );
    }
    if has_rules(&claude_md) {
        ok("CLAUDE.md git-actor section present".to_string());
    }
    if has_rules(&cursor_rule) {
        ok(".cursor/rules/git-actor.mdc present".to_string());
    }

    // MCP configs: present for detected clients, valid, command real.
    for target in &MCP_TARGETS {
        let path = root.join(target.rel_path);
        let client_detected = detected.iter().any(|d| agent_matches(&d.agent, target.agent));
        if path.exists() && json_unreadable(&path) {
            warn(
                format!("MCP config isn't valid JSON: {}", target.rel_path),
                "fix the JSON (or add the git-actor server manually) so the client can load it",
            );
            continue;
        }
        match mcp_config_command(&path, target) {
            Some(command) => {
                let command_path = Path::new(&command);
                if command.contains('/') && !command_path.exists() {
                    problem(
                        format!(
                            "MCP config {} points at missing binary: {command}",
                            target.rel_path
                        ),
                        "re-run `git-actor init` (did the binary move?)",
                    );
                } else {
                    ok(format!(
                        "MCP server configured for {} ({})",
                        target.label, target.rel_path
                    ));
                }
            }
            None if client_detected => warn(
                format!(
                    "{} detected but no git-actor MCP server in {}",
                    target.label, target.rel_path
                ),
                "run `git-actor init` so the agent can stamp itself via MCP",
            ),
            None => {}
        }
    }

    // History.
    match load_commits(repo, None, DEFAULT_FIX_WINDOW) {
        Ok(commits) if commits.is_empty() => {
            warn("no commits yet".to_string(), "make a commit; agent commits stamp automatically")
        }
        Ok(commits) => {
            let (report, ..) = build_report(&commits, DEFAULT_FIX_WINDOW);
            ok(format!(
                "history: {} commits, {:.1}% agent-written ({} inferred from Co-Authored-By)",
                report.total_commits, report.agent_percent, report.inferred_commits
            ));
        }
        Err(e) => problem(format!("couldn't read history: {e}"), "check `git log` works in this repo"),
    }

    println!();
    if problems > 0 {
        println!("doctor: {problems} problem(s), {warnings} warning(s)");
        Err(format!("doctor found {problems} problem(s)"))
    } else if warnings > 0 {
        println!("doctor: healthy, with {warnings} warning(s) worth a look");
        Ok(())
    } else {
        println!("doctor: all good — blame will tell the truth");
        Ok(())
    }
}

fn cmd_uninstall(repo: &str) -> Result<(), String> {
    let mut did_something = false;

    let hook = hook_path(repo)?;
    if hook.exists() && is_our_hook(&hook) {
        std::fs::remove_file(&hook).map_err(|e| e.to_string())?;
        println!("✓ removed hook: {}", pretty_path(&hook));
        did_something = true;
        let bak = hook.with_extension("bak");
        if bak.exists() {
            std::fs::rename(&bak, &hook).map_err(|e| e.to_string())?;
            println!("✓ restored your previous hook from {}", pretty_path(&bak));
        }
    } else if hook.exists() {
        println!("· hook exists but isn't ours — left untouched");
    }

    let root = repo_root(repo)?;
    for path in [
        root.join("CLAUDE.md"),
        root.join(".cursor/rules/git-actor.mdc"),
    ] {
        match remove_rules(&path) {
            Ok(true) => {
                println!(
                    "✓ removed git-actor section from {}",
                    path.strip_prefix(&root).unwrap_or(&path).display()
                );
                did_something = true;
            }
            Ok(false) => {}
            Err(e) => println!("⚠ {e}"),
        }
    }
    // MCP configs: remove only our entry, keep other servers.
    for target in &MCP_TARGETS {
        let path = root.join(target.rel_path);
        match remove_mcp_config(&path, target) {
            Ok(true) => {
                println!("✓ removed git-actor MCP server from {}", target.rel_path);
                did_something = true;
            }
            Ok(false) => {}
            Err(e) => println!("⚠ {e}"),
        }
    }

    // Tidy empty dirs we may have created (only succeeds if empty).
    let _ = std::fs::remove_dir(root.join(".cursor/rules"));
    let _ = std::fs::remove_dir(root.join(".cursor"));
    let _ = std::fs::remove_dir(root.join(".vscode"));

    if did_something {
        println!("git.actor removed. Stamped trailers in history stay — they're part of your commits now.");
    } else {
        println!("Nothing to remove — git.actor isn't set up in this repo.");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// stamp / report / export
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
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let ident = resolve_identity(agent, model, session, human, &message, &cwd);
    print!("{}", stamp_message(&message, &ident));
    Ok(())
}

/// Session ids agents export to the shell commands they run. Looked up by
/// the commit's own agent, since one agent can launch another and both
/// variables are then set. Cursor exports none.
const SESSION_ENV: &[(&str, &str)] = &[
    ("claude-code", "CLAUDE_CODE_SESSION_ID"),
    ("copilot", "COPILOT_AGENT_SESSION_ID"),
    ("codex", "CODEX_THREAD_ID"),
];

/// The committing agent's session id, from its environment. Only used
/// when nothing else named a session, and never for a commit being
/// replayed (rebase, cherry-pick, amend of a stamped commit): that work
/// belongs to an earlier session.
fn session_from_agent_env(msg_file: &str, message: &str, ident: &Identity) -> Option<String> {
    let agent = ident.agent.as_deref()?;
    let (_, var) = SESSION_ENV
        .iter()
        .find(|(name, _)| agent_matches(name, agent))?;
    if ident.session.is_some()
        || env_var("GIT_ACTOR_NO_SESSION").is_some()
        || parse_trailers(message).contains_key("Actor-Version")
    {
        return None;
    }
    let git_dir = Path::new(msg_file).parent()?;
    let replaying = ["rebase-merge", "rebase-apply", "CHERRY_PICK_HEAD"]
        .iter()
        .any(|marker| git_dir.join(marker).exists());
    if replaying {
        return None;
    }
    env_var(var)
        .filter(|id| id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

fn cmd_stamp_hook(msg_file: &str) -> Result<(), String> {
    let message = std::fs::read_to_string(msg_file).map_err(|e| e.to_string())?;

    // A pending MCP stamp wins: the agent introduced itself through
    // `stamp_commit` for exactly this commit. Apply it, then clear it
    // so it can never stamp a second commit by accident.
    if let Some((pending_path, pending)) = find_pending(msg_file) {
        let mut ident = pending.identity();
        ident.session = session_from_agent_env(msg_file, &message, &ident).or(ident.session);
        std::fs::write(msg_file, stamp_message(&message, &ident))
            .map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&pending_path);
        return Ok(());
    }

    // Otherwise recognise an agent commit by env, by a Co-Authored-By
    // agent trailer the tool wrote, or by trailers the agent wrote
    // itself. Anything else is a human commit — leave it alone, even
    // on a machine full of agents.
    let is_agent = env_var("GIT_ACTOR_AGENT").is_some()
        || parse_coauthor(&message).is_some()
        || parse_trailers(&message).contains_key("Agent");
    if !is_agent {
        return Ok(());
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut ident = resolve_identity(None, None, None, None, &message, &cwd);
    ident.session = session_from_agent_env(msg_file, &message, &ident).or(ident.session);
    std::fs::write(msg_file, stamp_message(&message, &ident)).map_err(|e| e.to_string())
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
    /// Agent commits inferred from Co-Authored-By (pre-git-actor history).
    inferred_commits: usize,
    per_agent: serde_json::Map<String, serde_json::Value>,
    per_model: serde_json::Map<String, serde_json::Value>,
    per_reviewer: serde_json::Map<String, serde_json::Value>,
    agent_insertions: u64,
    agent_deletions: u64,
    outcomes: Outcomes,
    fix_rate: FixRate,
    /// Distinct agent sessions, and the agent commits that name one.
    session_count: usize,
    commits_with_session: usize,
}

/// How one agent session fared.
#[derive(Serialize)]
struct SessionStats<'a> {
    session: &'a str,
    agent: &'a str,
    commits: usize,
    insertions: u64,
    deletions: u64,
    needs_fix: usize,
    reverted: usize,
    last_commit: &'a str,
    #[serde(skip)]
    last_timestamp: i64,
}

/// Agent commits grouped by session, latest first. The agent is part of the
/// key: two tools can hand out the same id.
fn session_stats(commits: &[Commit]) -> Vec<SessionStats<'_>> {
    let mut index: HashMap<(&str, &str), usize> = HashMap::new();
    let mut sessions: Vec<SessionStats> = Vec::new();
    for c in commits {
        let (Some(agent), Some(session)) = (c.agent.as_deref(), c.session.as_deref()) else {
            continue;
        };
        let i = *index.entry((agent, session)).or_insert_with(|| {
            sessions.push(SessionStats {
                session,
                agent,
                commits: 0,
                insertions: 0,
                deletions: 0,
                needs_fix: 0,
                reverted: 0,
                last_commit: &c.date,
                last_timestamp: c.timestamp,
            });
            sessions.len() - 1
        });
        let s = &mut sessions[i];
        s.commits += 1;
        s.insertions += c.insertions;
        s.deletions += c.deletions;
        s.needs_fix += usize::from(c.label == "needs_fix");
        s.reverted += usize::from(c.label == "negative");
        if c.timestamp > s.last_timestamp {
            s.last_commit = &c.date;
            s.last_timestamp = c.timestamp;
        }
    }
    sessions.sort_by_key(|s| std::cmp::Reverse(s.last_timestamp));
    sessions
}

/// Sessions listed in the terminal report; `--json` has them all.
const SESSIONS_SHOWN: usize = 5;

fn format_sessions(sessions: &[SessionStats]) -> Vec<String> {
    sessions
        .iter()
        .take(SESSIONS_SHOWN)
        .map(|s| {
            format!(
                "  {}  {}  {}: {} commit{}, +{} / -{}, {} fixed, {} reverted",
                s.last_commit.get(..10).unwrap_or(s.last_commit),
                s.agent,
                s.session,
                s.commits,
                if s.commits == 1 { "" } else { "s" },
                s.insertions,
                s.deletions,
                s.needs_fix,
                s.reverted
            )
        })
        .collect()
}

#[derive(Serialize)]
struct Outcomes {
    positive: usize,
    needs_fix: usize,
    negative: usize,
    /// Positive so far, but newer than the fix window.
    unsettled: usize,
}

/// Share of commits fixed within the window, agent and human by the same
/// rule. Commits newer than the window are left out: a fix may still come.
#[derive(Serialize)]
struct FixRate {
    window_days: u32,
    agent_percent: Option<f64>,
    human_percent: Option<f64>,
}

fn fix_rate(commits: &[Commit], fix_window: u32) -> FixRate {
    let window = i64::from(fix_window) * DAY;
    let newest = commits.iter().map(|c| c.timestamp).max().unwrap_or(0);
    let percent = |agent: bool| {
        let old: Vec<&Commit> = commits
            .iter()
            .filter(|c| c.is_agent_commit == agent && newest - c.timestamp >= window)
            .collect();
        let fixed = old.iter().filter(|c| !c.fixup_commits.is_empty()).count();
        (!old.is_empty()).then(|| (1000.0 * fixed as f64 / old.len() as f64).round() / 10.0)
    };
    FixRate {
        window_days: fix_window,
        agent_percent: percent(true),
        human_percent: percent(false),
    }
}

fn to_map(counts: &[(String, usize)]) -> serde_json::Map<String, serde_json::Value> {
    counts
        .iter()
        .map(|(k, n)| (k.clone(), serde_json::Value::from(*n)))
        .collect()
}

fn build_report(
    commits: &[Commit],
    fix_window: u32,
) -> (
    Report,
    Vec<(String, usize)>,
    Vec<(String, usize)>,
    Vec<(String, usize)>,
) {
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
        inferred_commits: agent.iter().filter(|c| c.inferred).count(),
        per_agent: to_map(&per_agent),
        per_model: to_map(&per_model),
        per_reviewer: to_map(&per_reviewer),
        agent_insertions: agent.iter().map(|c| c.insertions).sum(),
        agent_deletions: agent.iter().map(|c| c.deletions).sum(),
        outcomes: Outcomes {
            positive: label_count("positive"),
            needs_fix: label_count("needs_fix"),
            negative: label_count("negative"),
            unsettled: agent
                .iter()
                .filter(|c| c.label == "positive" && !c.settled)
                .count(),
        },
        fix_rate: fix_rate(commits, fix_window),
        session_count: session_stats(commits).len(),
        commits_with_session: agent.iter().filter(|c| c.session.is_some()).count(),
    };
    (report, per_agent, per_model, per_reviewer)
}

fn format_report(
    report: &Report,
    per_agent: &[(String, usize)],
    per_model: &[(String, usize)],
    per_reviewer: &[(String, usize)],
    sessions: &[SessionStats],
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
    ];
    if report.inferred_commits > 0 {
        lines.push(format!(
            "  ({} inferred from Co-Authored-By trailers in existing history)",
            report.inferred_commits
        ));
    }
    lines.push(format!(
        "Agent lines: +{} / -{}",
        report.agent_insertions, report.agent_deletions
    ));
    lines.push(String::new());
    lines.push("Per agent:".to_string());
    if per_agent.is_empty() {
        lines.push("  (none yet — run `git-actor init`)".to_string());
    }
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
    ]);
    let rate = &report.fix_rate;
    if rate.window_days > 0 {
        let mut line = format!("  A fix counts for {} days.", rate.window_days);
        if o.unsettled > 0 {
            line += &format!(" {} positive may still change.", o.unsettled);
        }
        lines.push(line);
    }
    if let (Some(agent), Some(human)) = (rate.agent_percent, rate.human_percent) {
        lines.push(format!(
            "  Fixed, same rule for both:  {agent:.1}% of agent commits, {human:.1}% of human"
        ));
    }
    if !sessions.is_empty() {
        lines.push(String::new());
        lines.push(format!(
            "Sessions: {}, named by {} of {} agent commits. Latest:",
            report.session_count, report.commits_with_session, report.agent_commits
        ));
        lines.extend(format_sessions(sessions));
    }
    lines.extend([
        String::new(),
        "Run `git-actor export` for the labelled JSONL dataset.".to_string(),
    ]);
    lines.join("\n")
}

const REPORT_HTML: &str = include_str!("report.html");

fn median(mut values: Vec<usize>) -> usize {
    values.sort_unstable();
    values.get(values.len() / 2).copied().unwrap_or(0)
}

/// Seconds as days, to three decimals.
fn days(seconds: i64) -> f64 {
    (seconds as f64 / 86.4).round() / 1000.0
}

/// The HTML report: one offline file with the data inlined. Author names,
/// emails, subjects and file paths are left out so it is safer to share.
/// Session ids are in it: they are what the session table groups by.
fn render_html(repo_name: &str, commits: &[Commit], fix_window: u32) -> Result<String, String> {
    let rows: Vec<serde_json::Value> = commits
        .iter()
        .map(|c| {
            let days_to_fix = c.first_fix.map(days);
            let model = c
                .agent
                .as_ref()
                .map(|_| c.model.as_deref().unwrap_or("(unspecified)"));
            serde_json::json!([
                c.timestamp,
                c.agent,
                c.insertions,
                c.deletions,
                days_to_fix,
                !c.survived,
                model,
                c.agent.as_ref().and(c.session.as_ref())
            ])
        })
        .collect();
    let median_files = |agent: bool| {
        median(
            commits
                .iter()
                .filter(|c| c.is_agent_commit == agent)
                .map(|c| c.files.len())
                .collect(),
        )
    };
    let data = serde_json::json!({
        "repo": repo_name,
        "rows": rows,
        "files": [median_files(true), median_files(false)],
        "window": fix_window,
    });
    // Trailers are free text: `<` must not be able to close the script tag.
    let data = serde_json::to_string(&data)
        .map_err(|e| e.to_string())?
        .replace('<', "\\u003c");
    let name = repo_name
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;");
    Ok(REPORT_HTML
        .replace("__REPO__", &name)
        .replace("__DATA__", &data))
}

fn cmd_report(
    repo: &str,
    range: Option<&str>,
    json: bool,
    html: Option<&str>,
    fix_window: u32,
) -> Result<(), String> {
    if html.is_some() && fix_window == 0 {
        return Err("--html needs a --fix-window of at least 1 day".to_string());
    }
    let commits = load_commits(repo, range, fix_window)?;
    if let (Some(path), false) = (html, commits.is_empty()) {
        let root = repo_root(repo)?;
        let name = root.file_name().unwrap_or_default().to_string_lossy();
        std::fs::write(path, render_html(&name, &commits, fix_window)?)
            .map_err(|e| format!("cannot write {path}: {e}"))?;
        eprintln!("wrote report for {} commits to {path}", commits.len());
        return Ok(());
    }
    let (report, per_agent, per_model, per_reviewer) = build_report(&commits, fix_window);
    let sessions = session_stats(&commits);
    if json {
        let mut value = serde_json::to_value(&report).map_err(|e| e.to_string())?;
        value["sessions"] = serde_json::to_value(&sessions).map_err(|e| e.to_string())?;
        println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?
        );
    } else if commits.is_empty() {
        println!("No commits yet — nothing to attribute. Run `git-actor init`,");
        println!("make a commit, and `git-actor report` will have a story to tell.");
    } else {
        println!(
            "{}",
            format_report(
                &report,
                &per_agent,
                &per_model,
                &per_reviewer,
                &session_stats(&commits),
            )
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
    /// How the model identity was established:
    /// detected | config | env | mcp | self-reported (null when unknown).
    /// Filter on this when dataset quality matters.
    model_source: Option<&'a str>,
    session: Option<&'a str>,
    /// From MCP `record_session`, joined by session id (null when the
    /// agent recorded no summary). Summary only, never raw prompts.
    prompt_summary: Option<&'a str>,
    /// Files the agent said it touched that session, when recorded.
    session_files_touched: Option<&'a [String]>,
    reviewer: Option<&'a str>,
    is_agent_commit: bool,
    /// True when attribution was inferred from a Co-Authored-By trailer
    /// rather than stamped by git-actor.
    inferred: bool,
    files_changed: &'a [String],
    insertions: u64,
    deletions: u64,
    survived: bool,
    reverted_by: Option<&'a str>,
    is_revert: bool,
    /// Fix commits within the fix window.
    fixup_commits: &'a [String],
    /// Days to the first later fix, even past the window. Lets you relabel
    /// with another window without a new export.
    days_to_first_fix: Option<f64>,
    /// False while the outcome can still change. Filter on true before
    /// training on `positive` rows.
    settled: bool,
    label: &'a str,
}

/// A piece of identity `check` can require.
#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
enum Field {
    Model,
    Session,
    Reviewer,
}

impl Field {
    fn trailer(self) -> &'static str {
        match self {
            Field::Model => "Model",
            Field::Session => "Session",
            Field::Reviewer => "Human-Reviewer",
        }
    }

    fn missing_from(self, c: &Commit) -> bool {
        let value = match self {
            Field::Model => &c.model,
            Field::Session => &c.session,
            Field::Reviewer => &c.reviewer,
        };
        value.as_deref().is_none_or(|v| v.trim().is_empty())
    }
}

/// Fail when an agent commit in `range` lacks required identity. Commits
/// with no agent trailer cannot be told apart from human ones, so they are
/// counted and reported, never failed.
fn cmd_check(repo: &str, range: &str, require: &[Field], json: bool) -> Result<(), String> {
    repo_root(repo)?;
    // `load_commits` treats an unknown revision as an empty repo. A gate
    // must not pass because CI fetched too little history.
    if range.starts_with('-') || git(repo, &["rev-list", "--max-count=1", range, "--"]).is_err() {
        return Err(format!(
            "cannot read the range '{range}'. In CI, fetch the full history \
             first (actions/checkout: fetch-depth: 0)."
        ));
    }
    let commits = load_commits(repo, Some(range), DEFAULT_FIX_WINDOW)?;
    let agent: Vec<&Commit> = commits.iter().filter(|c| c.is_agent_commit).collect();
    let failures: Vec<(&Commit, Vec<&str>)> = agent
        .iter()
        .map(|c| {
            let missing = require
                .iter()
                .filter(|f| f.missing_from(c))
                .map(|f| f.trailer())
                .collect::<Vec<_>>();
            (*c, missing)
        })
        .filter(|(_, missing)| !missing.is_empty())
        .collect();
    let untagged = commits.len() - agent.len();

    if json {
        let value = serde_json::json!({
            "range": range,
            "required": require.iter().map(|f| f.trailer()).collect::<Vec<_>>(),
            "passed": failures.is_empty(),
            "agent_commits": agent.len(),
            "untagged_commits": untagged,
            "failures": failures.iter().map(|(c, missing)| serde_json::json!({
                "sha": c.sha,
                "subject": c.subject,
                "agent": c.agent,
                "missing": missing,
            })).collect::<Vec<_>>(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "git.actor check {range}: {} agent commit{}, {untagged} without an agent trailer (not checked)",
            agent.len(),
            if agent.len() == 1 { "" } else { "s" },
        );
        for (c, missing) in &failures {
            // Subjects are untrusted: keep escape codes out of CI logs.
            let subject: String = c.subject.chars().filter(|ch| !ch.is_control()).collect();
            println!(
                "  {}  {subject}\n    {}, missing: {}",
                &c.sha[..c.sha.len().min(9)],
                c.agent.as_deref().unwrap_or_default(),
                missing.join(", ")
            );
        }
        if failures.is_empty() {
            println!("Every agent commit names what is required.");
        } else {
            println!(
                "\nAdd what is missing to the latest commit with, for example:\n  \
                 git commit --amend --no-edit --trailer \"{}: ...\"\n\
                 For older commits use `git rebase -i`. Install the hook \
                 (`git-actor init`) so new commits are stamped.",
                failures[0].1[0]
            );
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} of {} agent commits lack required identity",
            failures.len(),
            agent.len()
        ))
    }
}

fn cmd_export(
    repo: &str,
    range: Option<&str>,
    output: Option<&str>,
    fix_window: u32,
) -> Result<(), String> {
    let commits = load_commits(repo, range, fix_window)?;
    let sessions = load_sessions(repo);
    let mut buf = String::new();
    for c in &commits {
        let session_record = c.session.as_ref().and_then(|id| sessions.get(id));
        let row = ExportRow {
            sha: &c.sha,
            author: &c.author,
            author_email: &c.author_email,
            date: &c.date,
            subject: &c.subject,
            agent: c.agent.as_deref(),
            model: c.model.as_deref(),
            model_source: c.model_source.as_deref(),
            session: c.session.as_deref(),
            prompt_summary: session_record.and_then(|s| s.prompt_summary.as_deref()),
            session_files_touched: session_record.map(|s| s.files_touched.as_slice()),
            reviewer: c.reviewer.as_deref(),
            is_agent_commit: c.is_agent_commit,
            inferred: c.inferred,
            files_changed: &c.files,
            insertions: c.insertions,
            deletions: c.deletions,
            survived: c.survived,
            reverted_by: c.reverted_by.as_deref(),
            is_revert: c.is_revert,
            fixup_commits: &c.fixup_commits,
            days_to_first_fix: c.first_fix.map(days),
            settled: c.settled,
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

// ---------------------------------------------------------------------------
// MCP server (stdio, JSON-RPC 2.0, newline-delimited)
// ---------------------------------------------------------------------------
//
// Hand-rolled on serde_json: the surface we need (initialize, ping,
// tools/list, tools/call) is small, and a single static binary with no
// async runtime is worth more here than an SDK. The model an agent
// reports through MCP is structured self-report — labelled
// Model-Source: mcp, never dressed up as detected.

fn mcp_tools() -> serde_json::Value {
    serde_json::json!([
        {
            "name": "stamp_commit",
            "description": "Introduce yourself before committing. Records your agent/model/session so the git-actor prepare-commit-msg hook stamps your next commit with identity trailers (Model-Source: mcp). If you pass a commit message, the stamped message is returned too. Report your actual model name — never guess.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": "Your agent/tool name, e.g. cursor, copilot, claude-code"},
                    "model": {"type": "string", "description": "The exact model you are running as"},
                    "session": {"type": "string", "description": "Session/conversation id, if you know it"},
                    "human_reviewer": {"type": "string", "description": "The human who asked for / will review this work, if known"},
                    "message": {"type": "string", "description": "Optional commit message to stamp and return"}
                },
                "required": ["agent", "model"]
            }
        },
        {
            "name": "record_session",
            "description": "Record a short summary of this session so export can join prompt context to commit outcomes by session id. Summary only — never raw prompts, transcripts, code, or secrets.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string"},
                    "model": {"type": "string", "description": "The exact model you are running as"},
                    "session": {"type": "string", "description": "Session/conversation id, matching the Session trailer. In a shell: $CLAUDE_CODE_SESSION_ID, $CODEX_THREAD_ID or $COPILOT_AGENT_SESSION_ID"},
                    "prompt_summary": {"type": "string", "description": "One or two sentences: what was asked, what you did"},
                    "files_touched": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["agent", "model", "session"]
            }
        },
        {
            "name": "report",
            "description": "Attribution report for this repo: how much agents wrote, per agent/model/reviewer, and what happened to agent commits (survived / needed a fix / reverted).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "range": {"type": "string", "description": "Optional git rev range, e.g. origin/main..HEAD"}
                }
            }
        },
        {
            "name": "who_am_i",
            "description": "Which agents git-actor detects on this machine (with configured models), plus the repo attribution summary. Useful to confirm how you will be identified.",
            "inputSchema": {"type": "object", "properties": {}}
        }
    ])
}

fn arg_string(args: &serde_json::Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
}

fn required_arg(args: &serde_json::Value, key: &str) -> Result<String, String> {
    arg_string(args, key).ok_or_else(|| format!("missing required argument: {key}"))
}

/// Execute one MCP tool. Returns (human-readable text, structured data).
fn mcp_call_tool(
    repo: &str,
    name: &str,
    args: &serde_json::Value,
) -> Result<(String, serde_json::Value), String> {
    match name {
        "stamp_commit" => {
            let pending = PendingStamp {
                agent: validate_value("agent", &required_arg(args, "agent")?)?,
                model: validate_value("model", &required_arg(args, "model")?)?,
                session: validate_optional("session", arg_string(args, "session"))?,
                human_reviewer: validate_optional(
                    "human_reviewer",
                    arg_string(args, "human_reviewer").or_else(|| arg_string(args, "human")),
                )?,
                model_source: "mcp".to_string(),
                recorded_at: unix_now(),
            };
            let path = write_pending(repo, &pending)?;
            let ident = pending.identity();
            let message = arg_string(args, "message").unwrap_or_default();
            let stamped = stamp_message(&message, &ident);
            let text = format!(
                "Recorded pending stamp for {} ({}) — the hook will apply it to \
                 the next commit and clear it. Pending file: {}\n\n{}",
                pending.agent,
                pending.model,
                path.display(),
                stamped.trim_end()
            );
            Ok((
                text,
                serde_json::json!({
                    "agent": pending.agent,
                    "model": pending.model,
                    "model_source": "mcp",
                    "session": pending.session,
                    "human_reviewer": pending.human_reviewer,
                    "pending_path": path.display().to_string(),
                    "stamped_message": stamped,
                }),
            ))
        }
        "record_session" => {
            let files_touched: Vec<String> = args
                .get("files_touched")
                .and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let record = SessionRecord {
                agent: validate_value("agent", &required_arg(args, "agent")?)?,
                model: validate_value("model", &required_arg(args, "model")?)?,
                session: validate_value("session", &required_arg(args, "session")?)?,
                prompt_summary: validate_optional(
                    "prompt_summary",
                    arg_string(args, "prompt_summary"),
                )?,
                files_touched,
                recorded_at: unix_now(),
            };
            let path = append_session(repo, &record)?;
            Ok((
                format!(
                    "Recorded session {} for {} ({}). It will join into \
                     `git-actor export` rows carrying Session: {}. Stored in {} \
                     (local only, not committed).",
                    record.session,
                    record.agent,
                    record.model,
                    record.session,
                    path.display()
                ),
                serde_json::json!({
                    "agent": record.agent,
                    "model": record.model,
                    "session": record.session,
                    "sessions_path": path.display().to_string(),
                }),
            ))
        }
        "report" => {
            let range = arg_string(args, "range");
            let commits = load_commits(repo, range.as_deref(), DEFAULT_FIX_WINDOW)?;
            let (report, per_agent, per_model, per_reviewer) = build_report(&commits, DEFAULT_FIX_WINDOW);
            let text = if commits.is_empty() {
                "No commits yet — nothing to attribute.".to_string()
            } else {
                format_report(
                    &report,
                    &per_agent,
                    &per_model,
                    &per_reviewer,
                    &session_stats(&commits),
                )
            };
            Ok((
                text,
                serde_json::to_value(&report).map_err(|e| e.to_string())?,
            ))
        }
        "who_am_i" => {
            let root = repo_root(repo)?;
            let detected = detect_agents(home_dir().as_deref(), &root);
            let commits = load_commits(repo, None, DEFAULT_FIX_WINDOW)?;
            let (report, ..) = build_report(&commits, DEFAULT_FIX_WINDOW);
            let mut lines = vec!["Agents detected on this machine:".to_string()];
            if detected.is_empty() {
                lines.push("  (none — stamp_commit still works, you introduce yourself)".to_string());
            }
            for d in &detected {
                match &d.model {
                    Some(model) => lines.push(format!("  {} (model: {}) via {}", d.agent, model, d.source)),
                    None => lines.push(format!("  {} via {}", d.agent, d.source)),
                }
            }
            lines.push(format!(
                "Repo: {} commits, {:.1}% agent-written.",
                report.total_commits, report.agent_percent
            ));
            Ok((
                lines.join("\n"),
                serde_json::json!({
                    "detected_agents": detected.iter().map(|d| serde_json::json!({
                        "agent": d.agent, "model": d.model, "source": d.source
                    })).collect::<Vec<_>>(),
                    "report": serde_json::to_value(&report).map_err(|e| e.to_string())?,
                }),
            ))
        }
        other => Err(format!(
            "unknown tool: {other} (available: stamp_commit, record_session, report, who_am_i)"
        )),
    }
}

fn mcp_tool_result(text: String, structured: serde_json::Value, is_error: bool) -> serde_json::Value {
    serde_json::json!({
        "content": [{"type": "text", "text": text}],
        "structuredContent": structured,
        "isError": is_error
    })
}

fn cmd_mcp(repo: &str) -> Result<(), String> {
    // Fail fast with a friendly error if launched outside a repo;
    // MCP clients surface stderr, and tools would fail anyway.
    repo_root(repo)?;

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let response: Option<serde_json::Value> = match serde_json::from_str::<serde_json::Value>(line) {
            Err(e) => Some(serde_json::json!({
                "jsonrpc": "2.0", "id": null,
                "error": {"code": -32700, "message": format!("parse error: {e}")}
            })),
            Ok(request) => {
                let id = request.get("id").cloned();
                let method = request.get("method").and_then(|m| m.as_str()).unwrap_or("");
                let params = request
                    .get("params")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
                // Notifications (no id) never get a response.
                if id.is_none() {
                    None
                } else {
                    let id = id.unwrap();
                    let result: Result<serde_json::Value, (i64, String)> = match method {
                        "initialize" => Ok(serde_json::json!({
                            "protocolVersion": params.get("protocolVersion")
                                .and_then(|v| v.as_str())
                                .unwrap_or("2024-11-05"),
                            "capabilities": {"tools": {"listChanged": false}},
                            "serverInfo": {"name": "git-actor", "version": VERSION},
                            "instructions": "AI agents commit code. Who's the actor? \
                                Before committing, call stamp_commit with your actual \
                                agent and model so the commit is attributed to you. \
                                Call record_session with a short summary (never raw \
                                prompts). Use report to see attribution stats."
                        })),
                        "ping" => Ok(serde_json::json!({})),
                        "tools/list" => Ok(serde_json::json!({"tools": mcp_tools()})),
                        "tools/call" => {
                            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            let args = params
                                .get("arguments")
                                .cloned()
                                .unwrap_or_else(|| serde_json::json!({}));
                            Ok(match mcp_call_tool(repo, name, &args) {
                                Ok((text, structured)) => {
                                    mcp_tool_result(text, structured, false)
                                }
                                Err(e) => mcp_tool_result(
                                    e.clone(),
                                    serde_json::json!({"error": e}),
                                    true,
                                ),
                            })
                        }
                        other => Err((-32601, format!("method not found: {other}"))),
                    };
                    Some(match result {
                        Ok(result) => serde_json::json!({
                            "jsonrpc": "2.0", "id": id, "result": result
                        }),
                        Err((code, message)) => serde_json::json!({
                            "jsonrpc": "2.0", "id": id,
                            "error": {"code": code, "message": message}
                        }),
                    })
                }
            }
        };
        if let Some(response) = response {
            writeln!(stdout, "{}", response).map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn run() -> Result<(), String> {
    match Cli::parse().command {
        Cmd::Init {
            repo,
            force,
            no_rules,
            rules_all,
            no_mcp,
            mcp_all,
        } => cmd_init(&repo, force, no_rules, rules_all, no_mcp, mcp_all),
        Cmd::Mcp { repo } => cmd_mcp(&repo),
        Cmd::Doctor { repo } => cmd_doctor(&repo),
        Cmd::Uninstall { repo } => cmd_uninstall(&repo),
        Cmd::Stamp {
            agent,
            model,
            session,
            human,
            message,
        } => cmd_stamp(agent, model, session, human, message),
        Cmd::InstallHook { repo, force } => cmd_install_hook(&repo, force),
        Cmd::Report {
            repo,
            range,
            json,
            html,
            fix_window,
        } => cmd_report(&repo, range.as_deref(), json, html.as_deref(), fix_window),
        Cmd::Export {
            repo,
            range,
            output,
            fix_window,
        } => cmd_export(&repo, range.as_deref(), output.as_deref(), fix_window),
        Cmd::Check {
            repo,
            range,
            require,
            json,
        } => cmd_check(&repo, &range, &require, json),
        Cmd::StampHook { msg_file } => cmd_stamp_hook(&msg_file),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
