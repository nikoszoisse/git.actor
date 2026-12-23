# Changelog

All notable changes to git-actor. Format follows
[Keep a Changelog](https://keepachangelog.com); versions follow semver.

## [Unreleased]

### Added
- `git-actor report --html <file>` writes the report as one self-contained
  HTML page: commits per month, breakdown by agent and model, and agent and
  human fix rates side by side within a 7, 14 or 30 day window. No names,
  emails, commit subjects or file paths are included.
- The hook fills in the `Session:` trailer for Claude Code, Copilot CLI and
  Codex from the id each one exports, when no session was given. Rebased,
  cherry-picked and already stamped commits keep what they had.
  `GIT_ACTOR_NO_SESSION=1` turns it off.

- `report` groups agent commits by session: the latest five in the terminal,
  the latest 20 in the HTML page and all of them in `--json`.
- `git-actor check --range <range>` fails when an agent commit does not name
  its model, session and human reviewer. `--require` picks the fields. It
  also fails when the range cannot be read, for example in a shallow clone.
- `--fix-window DAYS` on `report` and `export`.
- `export` rows carry `days_to_first_fix` and `settled`. `report` shows how
  many positives may still change, and the agent and human fix rates by the
  same rule.

### Changed
- **`needs_fix` now counts only fixes within 14 days.** Before, any later fix
  commit counted, so nearly every old commit on a busy file was labelled
  `needs_fix`. `fixup_commits` lists the fixes inside the window. Use
  `--fix-window 0` for the old labels.

### Fixed
- **Security: the PR report workflow (`git-actor.yml`) ran parts of commit
  messages as shell commands.** If you copied it, replace your copy;
  upgrading the binary does not change it. The posted comment also contains
  the report now.
- Human co-authors with a `github.com`, `google.com`, `openai.com` or
  `anthropic.com` address are no longer counted as agents. That includes
  every `@users.noreply.github.com` address, which counted as Copilot.

## [0.3.0] — agents introduce themselves (MCP)

### Added
- `git-actor mcp` — Model Context Protocol server over stdio
  (JSON-RPC 2.0, newline-delimited; hand-rolled on serde_json, no SDK,
  no async runtime). Supports `initialize`, `ping`, `tools/list`,
  `tools/call`. Tools:
  - `stamp_commit` — the agent reports its actual agent/model/session;
    recorded as a pending stamp in `.git/actor/pending.json`, applied
    by the prepare-commit-msg hook to the next commit and cleared.
    Labelled `Model-Source: mcp` — structured self-report, honestly
    below `detected`/`config` in the trust chain. Identity values are
    validated single-line (no trailer injection).
  - `record_session` — session summary + files touched appended to
    `.git/actor/sessions.jsonl` (local only, never committed).
    Summary only by design, never raw prompts/transcripts.
  - `report` / `who_am_i` — attribution stats and detected agents,
    so agents can see their own track record.
- `init` writes MCP config for detected clients, merging with existing
  servers and preserving other keys: Cursor `.cursor/mcp.json`
  (`mcpServers`), VS Code/Copilot `.vscode/mcp.json` (`servers`,
  `type: stdio`), Claude Code `.mcp.json` (`mcpServers`). Command is
  this binary's absolute path so it works immediately. `--no-mcp`
  skips, `--mcp-all` writes all three. Non-JSON (JSONC) configs are
  left untouched with a warning, never clobbered.
- `doctor` checks MCP configs (valid JSON, our entry present, command
  binary exists); `uninstall` removes only our entry, preserving other
  servers, deleting files it created whole.
- Export joins recorded sessions by session id: new `prompt_summary`
  and `session_files_touched` fields (additive, null when unrecorded).
- Agent instruction files now tell agents to prefer the MCP
  `stamp_commit` / `record_session` tools when configured.

### Changed
- Model-Source trust chain gains `mcp` between `env` and
  `self-reported`; re-stamping preserves it.

## [0.2.0] — plug and play

### Added
- `git-actor init` — one command, zero configuration:
  - detects Claude Code, Cursor, Copilot and Aider on the machine and
    reads the model each is configured with (best-effort, labelled);
  - installs the prepare-commit-msg hook (backs up a foreign hook only
    with `--force`, warns instead of failing otherwise);
  - drops marked, idempotent instruction sections for detected agents
    (`CLAUDE.md`, `.cursor/rules/git-actor.mdc`); `--no-rules` skips,
    `--rules-all` writes for every supported agent; user content is
    never overwritten;
  - backfills attribution from existing `Co-Authored-By:` agent trailers
    and prints the first report immediately.
- `git-actor doctor` — checks hook, binary path, detected agents, config
  readability, rules files and history; prints a fix for every problem.
  Exits non-zero when problems are found.
- `git-actor uninstall` — removes the hook (restoring any backup) and
  marked rule sections; files created by init are removed whole.
- Model detection chain with confidence: `Co-Authored-By` trailer
  (`detected`) > agent config (`config`) > `GIT_ACTOR_MODEL` (`env`) >
  flag / agent-written trailer (`self-reported`). The winning signal is
  recorded in a new `Model-Source:` trailer.
- Backfill in `report`/`export`: unstamped commits with agent
  `Co-Authored-By:` trailers (Claude, Cursor, Copilot, Aider, Codex,
  Gemini, Devin, Windsurf, Cline, Cody, Amazon Q, Jules, Continue) are
  attributed, marked `inferred`, with model parsed from the co-author
  name where present (e.g. "Claude Sonnet 4.5" → `claude-sonnet-4.5`).
- The hook now also recognises agent commits by `Co-Authored-By:`
  trailer or agent-written trailers, not only `GIT_ACTOR_AGENT` env —
  human commits still pass through untouched.
- Export schema: new `model_source` and `inferred` fields (additive,
  backwards compatible). Report JSON: new `inferred_commits`.
- Friendlier `--help`, error messages with fixes, empty-repo handling.

### Changed
- Re-stamping preserves session/reviewer/model from existing trailers
  when nothing better is available, instead of dropping them.

## [0.1.0] — first release

- Rust CLI (single binary): `stamp`, `install-hook`, `report`, `export`.
- Identity trailers: Agent / Model / Session / Human-Reviewer /
  Actor-Version, idempotent stamping, env-var identity for the hook.
- Outcome labels for the retraining dataset: `positive` (survived),
  `needs_fix` (later fix commit touched the same files), `negative`
  (reverted), `human`.
- CI + release workflows (Linux/macOS binaries), PR report Action
  template, synthetic v1 → learn → v2 demo in `examples/`.
