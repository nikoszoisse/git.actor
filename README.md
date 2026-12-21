# git.actor

**AI agents commit code. Who's the actor?**

Claude, Cursor, Copilot and friends now write a serious share of the commits
in real repos — and `git blame` still says a human did it. There's no record
of *which* agent, *which* model, *which* session, or *who reviewed it*.

git.actor fixes that with the oldest trick in git: **trailers**.

```
Add parser

Agent: mate
Model: claude-x
Session: sess-1
Human-Reviewer: nikos
Actor-Version: 0.1.0
```

That's it. No server, no account, no database. The identity travels with the
commit, survives clones and forks, and any tool can read it.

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

## Install in 30 seconds

git.actor is a single Rust binary — no runtime, nothing to configure.

```sh
cargo install --git https://github.com/nikoszoisse/git.actor
# or build from source:
git clone https://github.com/nikoszoisse/git.actor
cd git.actor && cargo build --release
# binary: target/release/git-actor — put it on your PATH
```

Then install the hook in your repo and tell your agent who it is:

```sh
git-actor install-hook --repo /path/to/your/repo

export GIT_ACTOR_AGENT=mate          # or claude-code, cursor, copilot, …
export GIT_ACTOR_MODEL=claude-x
export GIT_ACTOR_SESSION=sess-1      # optional
export GIT_ACTOR_HUMAN=nikos         # the human who reviewed it
```

Every commit the agent makes is now stamped automatically. Human commits
(no env vars) pass through untouched. With the binary on your `PATH`,
`git actor report` works too — git finds `git-actor` for you.

Prefer stamping manually?

```sh
echo "Add parser" | git-actor stamp --agent mate --model claude-x --human nikos
```

Stamping is idempotent — re-stamping never duplicates trailers.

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

Run `git-actor export` for the labelled JSONL dataset.
```

`--json` for machines, `--range origin/main..HEAD` for just a PR's worth.
There's also a GitHub Action template in
[`.github/workflows/git-actor.yml`](.github/workflows/git-actor.yml) that
posts this summary as a PR comment.

## Export: the retraining dataset

```sh
git-actor export -o dataset.jsonl
```

One JSON row per commit:

```json
{"sha": "35956f7…", "author": "Nikos", "date": "2026-12-21T12:44:39+00:00",
 "subject": "Add parser", "agent": "mate", "model": "claude-x",
 "session": "sess-1", "reviewer": "nikos", "is_agent_commit": true,
 "files_changed": ["parser.rs"], "insertions": 1, "deletions": 0,
 "survived": true, "reverted_by": null, "is_revert": false,
 "fixup_commits": [], "label": "positive"}
```

Labels: `positive` (survived clean), `needs_fix` (a later `fix:` commit
touched the same files), `negative` (reverted), `human` (unstamped).
Join this against your prompts/sessions and you have per-model quality data
from your own codebase — not a public benchmark, *your* benchmark.

## Honest MVP status

This is a prototype, built in a day — by an AI agent (Mate), reviewed by a
human (Nikos). Fittingly. It started as a stdlib-only Python prototype to
prove the idea, then was rewritten in Rust for proper single-binary
distribution; the CLI, trailer format and dataset schema are unchanged.

What works: stamping, the hook, report, export, revert detection, tests
(`cargo test`).

Known limits, stated plainly:

- **Trailers are honour-system.** Nothing stops an agent (or human) lying.
  Signing/attestation is the obvious next step, not in this MVP.
- **`needs_fix` is a heuristic**: a later `fix:`/`hotfix:` commit touching a
  shared file. It can over-attribute fixes to older commits on hot files.
- Merge commits are skipped in report/export.
- The installed hook points at the `git-actor` binary by absolute path;
  re-run `install-hook` if you move it.
- No hosted service, no dashboard. Deliberately: the data is in your repo.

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
