# Example: v1 → learn → v2

**AI agents commit code. Who's the actor — and did their code survive?**

This is a runnable demo of the git.actor loop. It builds a small
**synthetic** repo (`shop-api`, illustrative data — not real usage),
lets three agents write code in "v1", watches what happens to that code
in review, turns the outcomes into labelled data, routes the work by
that data, and shows "v2" landing clean.

```sh
cargo build --release        # from the repo root, once
./examples/demo.sh           # creates the sample repo in a temp dir
# or: ./examples/demo.sh /tmp/my-demo
```

No hooks needed for the demo: agent commits carry their identity as
trailers right in the commit message. (In a real repo you wouldn't stamp
by hand — `git-actor init` detects your agents, installs the hook and
instruction files, backfills existing `Co-Authored-By:` history, and
prints the first report in one command.)

```
Add signed session tokens

Agent: mate
Model: claude-x
Session: sess-auth-1
Human-Reviewer: nikos
Actor-Version: 0.3.0
```

Human commits have no trailers. That one difference is the whole trick:
the identity travels with the commit, survives clones and forks, and
any tool can read it.

## v1: three agents, mixed outcomes

| Actor | Model | Wrote | What happened |
|---|---|---|---|
| mate | claude-x | session tokens, auth tests | survived review, stayed |
| cursor | gpt-x | amount parser | crashed on empty / EU-decimal input → human fix commit |
| cursor | gpt-x | billing totals | float-money rounding → rewritten with `Decimal` after review |
| copilot | gpt-x-mini | in-memory cache | raced under load → **reverted** |

Real output from `demo.sh` (`git-actor report` at the end of v1):

```console
git.actor report — AI agents commit code. Who's the actor?
==========================================================
Commits: 9  (5 agent, 4 human, 55.6% agent-written)
Agent lines: +24 / -0

Per agent:
  mate: 2
  cursor: 2
  copilot: 1
Per model:
  claude-x: 2
  gpt-x: 2
  gpt-x-mini: 1
Human reviewers:
  nikos: 5

What happened to agent commits (the retraining signal):
  survived clean (positive):  2
  needed a fix (needs_fix):   2
  reverted (negative):        1
  A fix counts for 14 days. 2 positive may still change.
```

Without trailers, `git log` would just say "nikos wrote everything,
some of it got fixed." With them, the repo answers *who* and *how it
fared* at the same time.

## The labels are the training data

`git-actor export` turns history into one JSONL row per commit,
labelled by what happened next:

- **`positive`** — agent code that survived review and stayed.
- **`needs_fix`** — a `fix:`/`hotfix:` commit touched the same files within
  14 days (`--fix-window`).
- **`negative`** — the commit was reverted (`This reverts commit …`).
- **`human`** — no agent trailers; your baseline.

```console
$ git-actor export
e3e3f0b  mate     claude-x    positive   Add signed session tokens
d702612  cursor   gpt-x       needs_fix  Add amount parser
02beaeb  copilot  gpt-x-mini  negative   Add in-memory cache
76c275a  cursor   gpt-x       needs_fix  Add billing totals
1b72b9a  mate     claude-x    positive   Add auth token tests
```

Each row carries the full context a training/eval pipeline needs —
agent, model, session, reviewer, files, diff size, and the outcome:

```json
{
  "sha": "d702612be746e4545934088942e0b4a5ab1af01d",
  "author": "nikos",
  "subject": "Add amount parser",
  "agent": "cursor",
  "model": "gpt-x",
  "session": "sess-parse-1",
  "reviewer": "nikos",
  "files_changed": ["app/parser.py"],
  "insertions": 3,
  "deletions": 0,
  "survived": true,
  "fixup_commits": ["3bf3cc4cd409bd86f98d21ee89f4990c2dea1da0"],
  "days_to_first_fix": 4.0,
  "settled": true,
  "label": "needs_fix"
}
```

**Every repo is already a labelled dataset of what agents got right
and wrong — git.actor makes the labels explicit.** Feed the export to
whatever you already run: fine-tuning (positive rows as targets,
negative rows as rejected samples — DPO-style pairs write themselves),
eval sets per model version, prompt tuning, or plain model selection.

## Learn: route work by outcomes, not vibes

Aggregating the v1 export per model (the demo script does this live):

```console
claude-x    positive 2/2  needs_fix 0  negative 0
gpt-x       positive 0/2  needs_fix 2  negative 0
gpt-x-mini  positive 0/1  needs_fix 0  negative 1

Routing decision (from the labels, not vibes):
  claude-x    -> auth + billing (sensitive code: 2/2 survived clean)
  gpt-x       -> tests only     (0/2 clean on prod code, both needed fixes)
  gpt-x-mini  -> docs only      (its one prod commit was reverted)
```

This is the interaction model: **you don't argue about which agent is
"better" — you query the repo.** `git-actor report --range` per sprint,
the export into your pipeline weekly, routing rules updated when a
model earns (or loses) a category. The sample is tiny on purpose; the
point is the loop, and it works the same at 5 commits or 50,000.

## v2: same agents, routed by the data

v2 commits follow the routing table: claude-x takes session refresh +
billing idempotency, gpt-x writes parser tests, gpt-x-mini writes docs.

```console
$ git-actor report --range v1-end..HEAD
Commits: 5  (4 agent, 1 human, 80.0% agent-written)
...
What happened to agent commits (the retraining signal):
  survived clean (positive):  4
  needed a fix (needs_fix):   0
  reverted (negative):        0
  A fix counts for 14 days. 4 positive may still change.
```

**v1: 2/5 agent commits positive (40%). v2: 4/4 (100%).** Same agents,
same human reviewer. The difference is that attribution made the
outcomes visible, so the work went to the model that had earned it —
and every v2 commit is now another labelled row that makes the next
routing decision (and the next fine-tune) smarter.

## How a team would actually run this

1. **Stamp** — `git-actor install-hook` + `GIT_ACTOR_AGENT` /
   `GIT_ACTOR_MODEL` / `GIT_ACTOR_HUMAN` env vars in each agent's
   environment. Human commits pass through untouched.
2. **Report in PRs** — the bundled GitHub Action
   (`.github/workflows/git-actor.yml`) comments the actor breakdown on
   every pull request: who wrote it, which model, who reviewed.
3. **Export on a schedule** — `git-actor export -o dataset.jsonl` in
   CI; ship it to your eval/fine-tuning pipeline.
4. **Route + retrain** — per-model/per-category outcome rates decide
   which agent gets auth, which gets tests, which gets docs — and the
   positive/negative pairs feed the next model iteration.

## Honest limits

- The sample data here is **synthetic and illustrative** — planted bugs,
  five agent commits. It demonstrates the loop, not a benchmark.
- Trailers are honour-system today: no signing/attestation yet.
- `needs_fix` is a heuristic (later fix commit touching shared files);
  it can over-attribute on hot files. `negative` (explicit revert) and
  `positive` (survived) are exact.
- Merge commits are skipped in report/export.
