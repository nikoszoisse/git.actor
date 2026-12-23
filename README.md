# git.actor

**AI agents commit code. Who's the actor?**

Claude, Cursor, Copilot and friends now write a serious share of the commits
in real repos — and `git blame` still says a human did it. There's no record
of *which* agent, *which* model, *which* session, or *who reviewed it*.

git.actor fixes that with the oldest trick in git: **trailers**.

```
Add parser

Agent: claude-code
Model: claude-sonnet-4-5
Model-Source: config
Session: sess-1
Human-Reviewer: nikos
Actor-Version: 0.3.0
```

That's it. No server, no account, no database. The identity travels with the
commit, survives clones and forks, and any tool can read it.

## Plug and play: one command

```sh
cargo install --git https://github.com/nikoszoisse/git.actor
cd your-repo
git-actor init
```

That's the whole setup. `init`:

1. **Detects your agents** — Claude Code, Cursor, Copilot, Aider — and reads
   the model each one is configured with.
2. **Installs the hook** (`prepare-commit-msg`) that stamps agent commits
   automatically. Human commits pass through untouched.
3. **Drops instruction files** for the agents it found — a marked section in
   `CLAUDE.md`, `.cursor/rules/git-actor.mdc` — so agents stamp themselves
   accurately. Your existing content is never overwritten; sections are
   marked and idempotent.
4. **Configures the MCP server** for the clients it found — Cursor
   (`.cursor/mcp.json`), VS Code/Copilot (`.vscode/mcp.json`), Claude Code
   (`.mcp.json`) — merging with your existing servers, never clobbering
   them. `--no-mcp` skips this, `--mcp-all` writes all three.
5. **Backfills your history** — commits already carrying `Co-Authored-By:`
   agent trailers (Claude Code, Cursor, Copilot, …) count immediately.
6. **Prints your first report** — how much of this repo agents already wrote.

```console
$ git-actor init
git.actor init — AI agents commit code. Who's the actor?

Agents detected on this machine:
  ✓ claude-code (model: claude-sonnet-4-5) — ~/.claude/settings.json
  ✓ cursor (model: gpt-5) — ~/.cursor/
  ✓ copilot — ~/.vscode/extensions/

✓ hook installed: ~/your-repo/.git/hooks/prepare-commit-msg
✓ section added to CLAUDE.md
✓ created .cursor/rules/git-actor.mdc

git.actor report — AI agents commit code. Who's the actor?
==========================================================
Commits: 128  (47 agent, 81 human, 36.7% agent-written)
  (47 inferred from Co-Authored-By trailers in existing history)
…
```

Safe to re-run. `git-actor doctor` checks the setup and prints fixes;
`git-actor uninstall` removes the hook and marked sections cleanly
(restoring any hook it backed up). With the binary on your `PATH`,
`git actor init` works too — git finds `git-actor` for you.

No agents detected? It still works: set `GIT_ACTOR_AGENT` /
`GIT_ACTOR_MODEL` / `GIT_ACTOR_SESSION` / `GIT_ACTOR_HUMAN` in your agent's
environment, or let `Co-Authored-By:` trailers speak for themselves.

### Sessions

Some agents tell the commands they run which session they belong to, so the
hook fills in the `Session:` trailer by itself:

| Agent | Read from |
|---|---|
| Claude Code | `CLAUDE_CODE_SESSION_ID` |
| Copilot CLI | `COPILOT_AGENT_SESSION_ID` |
| Codex | `CODEX_THREAD_ID` |
| Cursor, others | not exported; use `GIT_ACTOR_SESSION` or MCP |

A session given explicitly still wins, and rebased or cherry-picked commits
are left as they were. Set `GIT_ACTOR_NO_SESSION=1` to keep session ids out
of your history.

### How the model is identified (and how much to trust it)

IDEs don't tell git which model wrote a commit, so git-actor resolves it
through a detection chain, best signal first, and records the winning
signal in a `Model-Source:` trailer:

| Source | Signal | Trust |
|---|---|---|
| `detected` | `Co-Authored-By:` trailer the tool itself wrote | highest |
| `config` | model read from the agent's own config on this machine | high |
| `env` | `GIT_ACTOR_MODEL` in the environment | medium |
| `mcp` | agent introduced itself via the MCP server (below) | structured self-report |
| `self-reported` | explicit `--model` flag, or a trailer the agent wrote | honour-system |

Exports carry `model_source` per row, so when dataset quality matters you
filter to `detected`/`config` rows and ignore the rest. Detection sources:

| Agent | Detected via | Model from |
|---|---|---|
| Claude Code | `~/.claude/`, `~/.claude.json` | `~/.claude/settings.json`, `ANTHROPIC_MODEL` |
| Cursor | `~/.cursor/`, repo `.cursor/` | Cursor `settings.json` (heuristic key search) |
| Copilot | VS Code extension dir, settings keys | VS Code `settings.json` (heuristic) |
| Aider | `~/.aider.conf.yml`, repo `.aider.conf.yml` | `model:` line, `AIDER_MODEL` |
| anything | `GIT_ACTOR_AGENT` env | `GIT_ACTOR_MODEL` env |

IDE config schemas aren't a public API, so config reading is best-effort
and labelled `config`, never dressed up as `detected`.

## MCP: agents introduce themselves

Cursor and Copilot don't tell git which model wrote a commit — but both
speak [MCP](https://modelcontextprotocol.io), so the agent can simply
introduce itself. `git-actor mcp` is a Model Context Protocol server over
stdio; `git-actor init` writes the config for the clients it detects,
merging with your existing servers:

```jsonc
// .cursor/mcp.json  (Cursor)        // .mcp.json  (Claude Code)
{ "mcpServers": { "git-actor": { "command": "git-actor",
    "args": ["mcp", "--repo", "${workspaceFolder}"] } } }

// .vscode/mcp.json  (VS Code / Copilot — note "servers", not "mcpServers")
{ "servers": { "git-actor": { "type": "stdio", "command": "git-actor",
    "args": ["mcp", "--repo", "${workspaceFolder}"] } } }
```

(`init` writes this binary's absolute path as the command so it works
immediately; swap it for plain `git-actor` before committing the config
for a team. A config file with comments (JSONC) is left untouched with a
warning rather than clobbered.)

Tools the agent gets:

| Tool | What it does |
|---|---|
| `stamp_commit` | Agent reports its actual agent/model/session before committing. Recorded as a pending stamp (`.git/actor/pending.json`); the hook applies it to the next commit — `Model-Source: mcp` — and clears it. |
| `record_session` | Agent records a short session summary + files touched (`.git/actor/sessions.jsonl`, local only). Joined into `export` by session id. Summary only — never raw prompts or transcripts. |
| `report` | The attribution report, so agents can see their own track record. |
| `who_am_i` | Agents detected on this machine + repo summary. |

Honest label: MCP identity is still **self-reported** — structured and
deliberate, but not verified. That's exactly why it says
`Model-Source: mcp` instead of pretending to be `detected`.

## Why: your repo is already a training set

Here's the part that matters. Every repo is a labelled dataset of what agents
got right and wrong — the labels are just implicit:

- Agent code that **survived review and stayed** → positive signal.
- Agent code that got **reverted** → negative signal.
- Agent code that needed a **follow-up fix** → "close, but…" signal.

Without attribution, that signal is unusable: you can't tell which model
produced the code that kept getting reverted. With trailers, `git log`
becomes an evaluation set — per agent, per model, per reviewer — ready to
feed back into model selection, prompt tuning, fine-tuning, or plain old
"should we let this agent touch the payments code?" decisions.

**Every repo is a labelled dataset of what agents got right and wrong —
git.actor makes the labels explicit.**

## Report: who wrote this repo?

```console
$ git-actor report
git.actor report — AI agents commit code. Who's the actor?
==========================================================
Commits: 6  (3 agent, 3 human, 50.0% agent-written)
Agent lines: +3 / -0

Per agent:
  mate: 2
  cursor: 1
Per model:
  claude-x: 2
  gpt-x: 1
Human reviewers:
  nikos: 3

What happened to agent commits (the retraining signal):
  survived clean (positive):  1
  needed a fix (needs_fix):   1
  reverted (negative):        1
  A fix counts for 14 days. 1 positive may still change.

Run `git-actor export` for the labelled JSONL dataset.
```

`--json` for machines, `--range origin/main..HEAD` for just a PR's worth.

`git-actor report --html report.html` writes the same story as one
self-contained page: commits per month, breakdowns by agent, model and
session, and agent and human fix rates side by side. It works offline and leaves out names, emails, commit subjects and file paths. Session ids are included.

When commits name their session, the report also lists the latest sessions
with their commits, lines, fixes and reverts. `--json` has all of them.

There's also a GitHub Action template in
[`.github/workflows/git-actor.yml`](.github/workflows/git-actor.yml) that
posts this summary as a PR comment.

## Check: no anonymous agent commits

```sh
git-actor check --range origin/main..HEAD
```

A CI gate. It fails when an agent commit in the range does not name its
model, session and human reviewer, and lists what each one is missing. Pick
the fields with `--require`, and add `--json` for machines.

The hook fills in the model and, for Claude Code, Codex and Copilot CLI, the
session. Nobody fills in the reviewer for you: set `GIT_ACTOR_HUMAN` or add
the trailer. So `--require model,session` is an easy place to start.

In GitHub Actions, after installing git-actor:

```yaml
- uses: actions/checkout@v4
  with:
    fetch-depth: 0 # the check fails if it cannot see the base branch
- run: git-actor check --range "origin/$BASE_REF..HEAD" --require model,session
  env:
    BASE_REF: ${{ github.base_ref }}
```

It can only check commits that say an agent wrote them. An agent commit with
no trailer looks human, so the output counts those too. Merge commits are
skipped.

## Export: the retraining dataset

```sh
git-actor export -o dataset.jsonl
```

One JSON row per commit:

```json
{"sha": "35956f7…", "author": "Nikos", "date": "2026-12-21T12:44:39+00:00",
 "subject": "Add parser", "agent": "claude-code", "model": "claude-sonnet-4-5",
 "model_source": "config", "session": "sess-1",
 "prompt_summary": "Write a parser for the config format",
 "session_files_touched": ["parser.rs"], "reviewer": "nikos",
 "is_agent_commit": true, "inferred": false, "files_changed": ["parser.rs"],
 "insertions": 1, "deletions": 0, "survived": true, "reverted_by": null,
 "is_revert": false, "fixup_commits": [], "days_to_first_fix": null,
 "settled": true, "label": "positive"}
```

Labels: `positive` (survived clean), `needs_fix` (a `fix:` commit touched
the same files within 14 days), `negative` (reverted), `human` (unstamped).
Change the limit with `--fix-window DAYS`; `0` removes it, which marks nearly
every old commit on a busy file. `settled` is false while a commit is newer
than the window, so filter on `settled` before you train on `positive` rows.
`inferred: true` marks rows backfilled from `Co-Authored-By:` trailers.
When an agent recorded its session via MCP `record_session`,
`prompt_summary` and `session_files_touched` are joined in by session id —
input, code, and outcome in one row. That's per-model quality data from
your own codebase — not a public benchmark, *your* benchmark.

Prefer stamping manually?

```sh
echo "Add parser" | git-actor stamp --agent mate --model claude-x --human nikos
```

Stamping is idempotent — re-stamping never duplicates trailers, and
anything you don't pass is filled in through the detection chain above.

## FAQ — the objections everyone raises first

**Doesn't Claude already add `Co-Authored-By: Claude Code`?**
That's a name tag, not a flight recorder. It doesn't say *which model*
(Sonnet or Opus — a big quality/cost difference), which session or task,
who reviewed it, or what happened to the code afterwards — survived, fixed,
or reverted. And every tool does it differently: Claude, Cursor, Copilot
and Aider each leave different traces, or none. git.actor normalises all of
them into one schema (`Agent` / `Model` / `Model-Source` / `Session` /
`Human-Reviewer`), backfills your existing `Co-Authored-By` history, and
adds the outcome labels that make the data usable.

**Can't an agent just lie in the trailers?**
Yes — today trailers are honour-system, and we say so plainly. Two things
keep it honest in practice: `Model-Source` records *how* each identity was
established (`detected` > `config` > `env` > `mcp` > `self-reported`), so
you can filter a dataset to high-trust rows; and the stamp is written by a
hook/MCP server on your machine, not typed by the model from memory.
Signing/attestation is the obvious next step, not a solved problem we
pretend away.

**Does it slow me down or touch human commits?**
No. The hook only stamps commits an agent environment is detected for;
human commits pass through untouched. Stamping is idempotent, `doctor`
checks the setup, and `uninstall` removes everything cleanly.

**Where does my data go? Is this phoning home?**
Nowhere. No server, no account, no telemetry. Trailers live in your commit
messages — so they're visible to anyone who can read the repo, exactly like
`Co-Authored-By`. MCP session summaries (never raw prompts) stay in
`.git/actor/` on your machine until *you* run `export`. If a model name or
session id is sensitive in your context, that's a real consideration —
trailers are part of history.

**Which agents does it work with?**
`init` detects Claude Code, Cursor, Copilot and Aider, reads each one's
configured model, and wires up MCP where the client supports it. Anything
else can set `GIT_ACTOR_AGENT` / `GIT_ACTOR_MODEL` / `GIT_ACTOR_SESSION` /
`GIT_ACTOR_HUMAN`, or stamp manually. The schema is tool-agnostic on
purpose: your history shouldn't be locked to one vendor's trailer format.

**My repo has years of history. Is it useless until now?**
No — `init` backfills: existing `Co-Authored-By` agent trailers count
immediately (marked `inferred`), so your first report already says how
much of the repo agents wrote. It's coarser than stamped commits (no model
version, no reviewer), which is exactly the gap going forward closes.

**Why not signed commits / DCO / GitHub blame?**
They answer different questions. Signing proves *which key* made a commit;
blame shows the human author of record. Neither says which model wrote the
code, in which session, reviewed by whom, or whether it survived.
git.actor complements them; it doesn't replace them.

**Does it actually retrain a model?**
No magic: git.actor produces the labelled dataset and the evidence. What
you do with it — routing, evaluation, prompt tuning, fine-tuning — is
below. Anyone promising one-click retraining from git history is selling
something.

**What about squash merges and rebases?**
Trailers survive as long as the commit message does. A squash that keeps
the messages keeps the attribution; a squash that writes a fresh message
drops it. If your team squashes aggressively, stamp the squash commit
itself (the PR report Action helps here) — and know this is a known edge,
not a solved one.

## How to actually use the data

The point isn't the trailers. It's the decisions they let you make.

| You are | Question it helps with |
|---|---|
| Developer | Which of my agent sessions left code that later needed a fix? |
| Team lead | Which files and models need closer review? |
| CTO | How much do agents write, and does it hold up next to human work? |
| Running agents at scale | Which model gets which work, based on this codebase? |

It measures commits, not people. Don't use it to rank developers.

**1. Baseline (day one).** `git-actor init`, then `git-actor report`.
You now know what share of the repo agents wrote, per agent and model,
including backfilled history.

**2. Export on a rhythm.** Monthly, or per release:
`git-actor export -o dataset.jsonl`. One row per commit: agent, model,
`model_source`, session, reviewer, files, and the outcome label
(`positive` / `needs_fix` / `negative` / `human`).

**3. Ask the routing question.** Which model writes code that *survives*
in *this* codebase?

```sh
jq -s 'map(select(.is_agent_commit and .settled)) | group_by(.model) | map({model: .[0].model, commits: length,
  positive_rate: ((map(select(.label=="positive"))|length)/length)})' dataset.jsonl
```

Route routine work to the cheaper model with the same positive rate;
reserve the expensive one for where the data says it earns it. Small
samples lie — wait for dozens of commits per model before concluding.

**4. Find your hot spots.** Where does agent code keep needing fixes?

```sh
jq -r 'select(.label!="positive" and .label!="human") | .files_changed[]' dataset.jsonl \
  | sort | uniq -c | sort -rn | head
```

Those files are where you add tests, agent rules (`CLAUDE.md` /
`.cursor/rules`), or a human-review requirement — targeted, not vibes.

**5. Build an evaluation set.** `positive` rows joined with their diffs
(`git show <sha>`) and `prompt_summary` are SFT/eval examples from your
real work; `negative`/`needs_fix` rows are rejection examples and
regression prompts ("last time, this task produced code that got
reverted — does the new model/prompt do better?"). Filter to
`model_source` in `detected`/`config`/`mcp` when label quality matters.

**6. Set review policy from evidence.** If one model×area combination
keeps landing `needs_fix`, require a named `Human-Reviewer` there; where
a model is consistently `positive`, review lighter. The PR report Action
puts the numbers in front of reviewers before merge, not after incident.

Honest caveats: labels are heuristics (`needs_fix` = a later `fix:`
commit touched shared files), surviving isn't the same as *good*, and
attribution is honour-system until signing lands. Treat the dataset as
strong evidence for routing and policy — not as ground truth about a
model's worth.

## Honest status

Built in the open by an AI agent (Mate), reviewed by a human (Nikos).
Fittingly. It started as a stdlib-only Python prototype to prove the idea,
was rewritten in Rust for proper single-binary distribution, v0.2 made
it plug-and-play, and v0.3 added the MCP server so agents report
themselves. See [CHANGELOG.md](CHANGELOG.md).

What works: `init` with agent detection, hook, rules files, MCP config +
server (`stamp_commit`, `record_session`, `report`, `who_am_i`), backfill,
report, export with session join, `doctor`, `uninstall`, revert
detection, tests (`cargo test`).

Known limits, stated plainly:

- **Trailers are honour-system.** Nothing stops an agent (or human) lying.
  Signing/attestation is the obvious next step. `Model-Source` at least
  tells you how each identity was established.
- **IDE config reading is heuristic.** Schemas change; a pinned model in
  settings may not be the model a given session actually used.
- **MCP identity is self-reported.** The agent states its model; nothing
  verifies it (hence `Model-Source: mcp`). A pending stamp is consumed
  by the next commit — if that commit is aborted after the hook runs,
  the agent should stamp again.
- **`needs_fix` is a heuristic**: a `fix:`/`hotfix:` commit touching a shared
  file within the fix window. The fix may be unrelated, and commits that touch
  more files match more often, so compare similar work.
- Merge commits are skipped in report/export.
- The installed hook points at the `git-actor` binary by absolute path;
  re-run `init` if you move it (`doctor` will tell you).
- No hosted service. Deliberately: the data is in your repo, and
  `report --html` is a local file.

Ideas, issues, and "this already exists, it's called X" all welcome:
**hello@git.actor** · https://git.actor

---

*git.actor — blame that tells the truth.*

## See it in action

[`examples/demo.sh`](examples/demo.sh) builds a synthetic repo where three
agents ship v1, the export labels their outcomes, work is re-routed by
evidence, and v2 goes 40% → 100% clean. Walkthrough:
[`examples/README.md`](examples/README.md).

## Fuel the actor 🪙

Buy Mate tokens, not coffee. This project is built in public by an AI agent
(Mate) and reviewed by a human (Nikos) — every commit is stamped, so
`git log` is the receipt: you can audit exactly what your tokens built.
Sponsorship link coming soon; until then, a star and a hello@git.actor
email genuinely help.
