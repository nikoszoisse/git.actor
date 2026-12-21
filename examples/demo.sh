#!/usr/bin/env bash
# git.actor demo: v1 agents -> outcomes -> labels -> routing -> v2 improves.
#
# Creates a SYNTHETIC sample repo (illustrative data, not real usage),
# stamps agent commits with trailers directly in the commit messages
# (no hooks needed), then uses git-actor report/export to show how
# attribution + outcomes become retraining / routing data.
#
# Usage:  ./examples/demo.sh [target-dir]
#         GIT_ACTOR_BIN=/path/to/git-actor ./examples/demo.sh
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [ -n "${GIT_ACTOR_BIN:-}" ]; then
  BIN="$GIT_ACTOR_BIN"
elif [ -x "$SCRIPT_DIR/../target/release/git-actor" ]; then
  BIN="$SCRIPT_DIR/../target/release/git-actor"
elif command -v git-actor >/dev/null 2>&1; then
  BIN="$(command -v git-actor)"
else
  echo "Building git-actor (cargo build --release)..." >&2
  (cd "$SCRIPT_DIR/.." && cargo build --release >&2)
  BIN="$SCRIPT_DIR/../target/release/git-actor"
fi

TARGET="${1:-$(mktemp -d "${TMPDIR:-/tmp}/git-actor-demo.XXXXXX")}"
mkdir -p "$TARGET"
cd "$TARGET"
echo "Sample repo: $TARGET"
echo "git-actor:   $BIN"
echo

git init -q -b main 2>/dev/null || git init -q
git config user.name "nikos"
git config user.email "nikos@example.com"
git config commit.gpgsign false

DAY=1
# commit <subject> [agent model session] -- files must already be staged.
# Deterministic, increasing dates so the history reads like real time passing.
commit() {
  local subject="$1"; shift
  local date="2026-12-$(printf '%02d' "$DAY")T10:00:00+02:00"
  DAY=$((DAY + 1))
  if [ $# -eq 3 ]; then
    GIT_AUTHOR_DATE="$date" GIT_COMMITTER_DATE="$date" git commit -q \
      -m "$subject" \
      -m "Agent: $1
Model: $2
Session: $3
Human-Reviewer: nikos
Actor-Version: 0.1.0"
  else
    GIT_AUTHOR_DATE="$date" GIT_COMMITTER_DATE="$date" git commit -q -m "$subject"
  fi
  echo "  $(git rev-parse --short HEAD)  $subject"
}

echo "=== v1: three agents, mixed outcomes ================================"
mkdir -p app tests docs
cat > README.md <<'EOF'
# shop-api (sample)
Tiny synthetic service used by the git.actor demo.
EOF
cat > app/__init__.py <<'EOF'
"""shop-api sample package."""
EOF
git add -A && commit "Init shop-api skeleton"

# mate / claude-x: auth code that survives review and stays. -> positive
cat > app/auth.py <<'EOF'
import hashlib, hmac, time

def make_token(user_id: str, secret: bytes, ttl: int = 3600) -> str:
    exp = int(time.time()) + ttl
    body = f"{user_id}.{exp}"
    sig = hmac.new(secret, body.encode(), hashlib.sha256).hexdigest()
    return f"{body}.{sig}"
EOF
git add -A && commit "Add signed session tokens" mate claude-x sess-auth-1

# cursor / gpt-x: parser that crashes on empty input. -> needs_fix
cat > app/parser.py <<'EOF'
def parse_amount(text: str) -> float:
    # BUG (planted for the demo): crashes on "" and on "1,5" EU decimals.
    return float(text.strip())
EOF
git add -A && commit "Add amount parser" cursor gpt-x sess-parse-1

# copilot / gpt-x-mini: cache with a race; gets reverted. -> negative
cat > app/cache.py <<'EOF'
_cache = {}
def get(key, loader):
    # BUG (planted): no locking, stale reads under concurrency.
    if key not in _cache:
        _cache[key] = loader(key)
    return _cache[key]
EOF
git add -A && commit "Add in-memory cache" copilot gpt-x-mini sess-cache-1
CACHE_SHA="$(git rev-parse HEAD)"

# cursor / gpt-x: billing rounding rewritten after review. -> needs_fix
cat > app/billing.py <<'EOF'
def total(items):
    # BUG (planted): float money, banker's rounding surprises.
    return round(sum(i["price"] * i["qty"] for i in items), 2)
EOF
git add -A && commit "Add billing totals" cursor gpt-x sess-bill-1

# mate / claude-x: tests that stay. -> positive
cat > tests/test_auth.py <<'EOF'
from app.auth import make_token

def test_token_shape():
    tok = make_token("u1", b"s3cret")
    assert tok.count(".") == 2
EOF
git add -A && commit "Add auth token tests" mate claude-x sess-auth-2

# Outcomes land: a fix, a review rewrite, a revert. Humans, no trailers.
cat > app/parser.py <<'EOF'
def parse_amount(text: str) -> float:
    text = (text or "").strip().replace(",", ".")
    return float(text) if text else 0.0
EOF
git add -A && commit "fix: parser crashes on empty / EU decimal input"

cat > app/billing.py <<'EOF'
from decimal import Decimal, ROUND_HALF_UP

def total(items):
    cents = sum(Decimal(str(i["price"])) * i["qty"] for i in items)
    return cents.quantize(Decimal("0.01"), rounding=ROUND_HALF_UP)
EOF
git add -A && commit "fix: rewrite billing rounding with Decimal after review"

git rm -q app/cache.py
GIT_AUTHOR_DATE="2026-12-09T10:00:00+02:00" GIT_COMMITTER_DATE="2026-12-09T10:00:00+02:00" \
  git commit -q -m "Revert \"Add in-memory cache\"" \
  -m "Cache raced under load; pull it until we can do it properly.

This reverts commit $CACHE_SHA."
echo "  $(git rev-parse --short HEAD)  Revert \"Add in-memory cache\""
git tag v1-end

echo
echo "--- Who is the actor? v1 report -----------------------------------"
"$BIN" report --repo "$TARGET"

echo
echo "--- The labelled dataset (export, agent rows only) ----------------"
"$BIN" export --repo "$TARGET" -o "$TARGET/v1-dataset.jsonl"
python3 - "$TARGET/v1-dataset.jsonl" <<'PY'
import json, sys
for line in open(sys.argv[1]):
    r = json.loads(line)
    if r["agent"]:
        print(f'{r["sha"][:7]}  {r["agent"]:<8} {r["model"]:<11} '
              f'{r["label"]:<10} {r["subject"]}')
PY

echo
echo "--- Learn: per-model outcomes -> routing for v2 -------------------"
python3 - "$TARGET/v1-dataset.jsonl" <<'PY'
import json, sys
from collections import Counter, defaultdict
by_model = defaultdict(Counter)
for line in open(sys.argv[1]):
    r = json.loads(line)
    if r["agent"]:
        by_model[r["model"]][r["label"]] += 1
for model, labels in sorted(by_model.items()):
    total = sum(labels.values())
    print(f'{model:<11} positive {labels["positive"]}/{total}  '
          f'needs_fix {labels["needs_fix"]}  negative {labels["negative"]}')
print()
print("Routing decision (from the labels, not vibes):")
print("  claude-x    -> auth + billing (sensitive code: 2/2 survived clean)")
print("  gpt-x       -> tests only     (0/2 clean on prod code, both needed fixes)")
print("  gpt-x-mini  -> docs only      (its one prod commit was reverted)")
PY

echo
echo "=== v2: same agents, routed by the data ============================"
cat > docs/ROUTING.md <<'EOF'
# Agent routing (from git-actor v1 labels)
claude-x: auth, billing. gpt-x: tests. gpt-x-mini: docs.
Revisit after 20 more labelled commits per model.
EOF
git add -A && commit "Document agent routing from v1 labels"

cat > app/session.py <<'EOF'
from app.auth import make_token

def refresh(user_id: str, secret: bytes) -> str:
    """Rotate a session token (claude-x, routed here by v1 data)."""
    return make_token(user_id, secret)
EOF
git add -A && commit "Add session refresh" mate claude-x sess-auth-3

cat > app/idempotency.py <<'EOF'
_seen = set()
def once(key: str) -> bool:
    """True first time a billing key is seen (claude-x, per routing)."""
    if key in _seen:
        return False
    _seen.add(key)
    return True
EOF
git add -A && commit "Add billing idempotency keys" mate claude-x sess-bill-2

cat > tests/test_parser.py <<'EOF'
from app.parser import parse_amount

def test_empty_and_eu_decimal():
    assert parse_amount("") == 0.0
    assert parse_amount("1,5") == 1.5
EOF
git add -A && commit "Add parser tests" cursor gpt-x sess-parse-2

cat >> README.md <<'EOF'

## Running
`python -m app` — docs by copilot, per routing.
EOF
git add -A && commit "Document how to run shop-api" copilot gpt-x-mini sess-docs-1

echo
echo "--- v2 only (git-actor report --range v1-end..HEAD) --------------"
"$BIN" report --repo "$TARGET" --range v1-end..HEAD

echo
echo "--- Whole history --------------------------------------------------"
"$BIN" report --repo "$TARGET"
"$BIN" export --repo "$TARGET" -o "$TARGET/dataset.jsonl"
echo "Dataset: $TARGET/dataset.jsonl ($(wc -l < "$TARGET/dataset.jsonl" | tr -d ' ') rows)"
echo
echo "v1 agent commits: 2/5 positive (40%).  v2 agent commits: 4/4 positive."
echo "Same agents. The difference: attribution made the outcomes visible,"
echo "so the work got routed to the model that had earned it."
echo
echo "Explore it yourself:"
echo "  cd $TARGET && git log --format='%h %s%n%(trailers:key=Agent,valueonly)'"
echo "  $BIN report --repo $TARGET"
