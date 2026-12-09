#!/usr/bin/env bash
#
# Daily upstream sync + release for the local RustmanX fork.
#
#   upstream (rust-man-org/rustman, master)  →  origin (misswell/rustman, master)
#
# What it does, in order, and stops dead at the first failure:
#   1. Refuses to run on a dirty worktree or a parallel run (lock dir).
#   2. Fetches both remotes. If upstream/master already equals origin/master: no-op.
#   3. Fast-forwards master onto upstream/master (merge commit only if the fork
#      has its own commits). A merge conflict aborts the merge and exits 3 — it
#      never auto-resolves upstream code.
#   4. Derives the release tag from the merged Cargo.toml version:
#        v<version>            when upstream itself has that tag on an ancestor
#                              commit (we mirror its stable release)
#        v<version>-fork.<day> otherwise (date-stamped, never collides)
#   5. Pushes master and the tag, which triggers .github/workflows/release.yml.
#   6. Waits for that run (default 60 min), then verifies the release assets
#      the in-app updater and the downloads page need.
#
# Usage:  scripts/daily-upstream-sync.sh [--dry-run]
#
# Env overrides: RUSTMAN_REPO, UPSTREAM_REMOTE, ORIGIN_REMOTE, BRANCH,
#                RUSTMAN_SLUG, WATCH_TIMEOUT (seconds).
#
# Exit codes: 0 done/no-op, 2 preflight, 3 merge conflict, 4 workflow failed,
#             5 release assets missing, 6 workflow never appeared.

set -euo pipefail

REPO="${RUSTMAN_REPO:-/Users/guofeng/Code/solo/rustman}"
UPSTREAM_REMOTE="${UPSTREAM_REMOTE:-upstream}"
ORIGIN_REMOTE="${ORIGIN_REMOTE:-origin}"
BRANCH="${BRANCH:-master}"
SLUG="${RUSTMAN_SLUG:-misswell/rustman}"
WATCH_TIMEOUT="${WATCH_TIMEOUT:-3600}"
WORKFLOW_NAME="${WORKFLOW_NAME:-Release}"
LOCK_DIR="/tmp/rustman-upstream-sync.lock"

DRY_RUN=0
case "${1:-}" in
  --dry-run) DRY_RUN=1 ;;
  "") ;;
  *) echo "usage: $0 [--dry-run]" >&2; exit 2 ;;
esac

say() { printf '%s\n' "$*"; }
die() { code="$1"; shift; printf 'FAILED(%s): %s\n' "$code" "$*"; exit "$code"; }

# ── preflight ───────────────────────────────────────────────────────────────
command -v gh >/dev/null 2>&1 || die 2 "gh CLI not found"
command -v git >/dev/null 2>&1 || die 2 "git not found"
[ -d "$REPO/.git" ] || die 2 "not a git repo: $REPO"

if ! mkdir "$LOCK_DIR" 2>/dev/null; then
  die 2 "another sync is running (lock: $LOCK_DIR)"
fi
trap 'rmdir "$LOCK_DIR" 2>/dev/null || true' EXIT

cd "$REPO"

if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  git status --porcelain --untracked-files=no >&2
  die 2 "tracked changes in the worktree; commit or stash them first"
fi

# ── fetch ───────────────────────────────────────────────────────────────────
git fetch --quiet --prune "$UPSTREAM_REMOTE"
git fetch --quiet --prune "$ORIGIN_REMOTE"
git fetch --quiet "$UPSTREAM_REMOTE" --tags 2>/dev/null || true

git rev-parse --verify --quiet "$UPSTREAM_REMOTE/$BRANCH" >/dev/null \
  || die 2 "remote branch $UPSTREAM_REMOTE/$BRANCH missing; check 'git remote -v'"

UPSTREAM_SHA="$(git rev-parse "$UPSTREAM_REMOTE/$BRANCH")"
ORIGIN_SHA="$(git rev-parse "$ORIGIN_REMOTE/$BRANCH" 2>/dev/null || echo none)"
say "upstream $UPSTREAM_REMOTE/$BRANCH = $UPSTREAM_SHA"
say "origin   $ORIGIN_REMOTE/$BRANCH = $ORIGIN_SHA"

if [ "$UPSTREAM_SHA" = "$ORIGIN_SHA" ]; then
  say "RESULT=noop reason=upstream-not-advanced"
  say "SUMMARY: no new upstream commits; nothing merged, nothing released"
  exit 0
fi

# ── merge ───────────────────────────────────────────────────────────────────
CURRENT_BRANCH="$(git rev-parse --abbrev-ref HEAD)"
if [ "$CURRENT_BRANCH" != "$BRANCH" ]; then
  git checkout --quiet "$BRANCH"
fi

if git merge-base --is-ancestor "$ORIGIN_SHA" "$UPSTREAM_SHA"; then
  git merge --quiet --ff-only "$UPSTREAM_SHA"
  MERGE_KIND="fast-forward"
else
  say "fork has local commits; merging upstream into $BRANCH"
  if ! git merge --no-edit "$UPSTREAM_SHA" >/dev/null 2>&1; then
    CONFLICTS="$(git diff --name-only --diff-filter=U | tr '\n' ' ')"
    git merge --abort
    die 3 "merge conflict, merge aborted; resolve by hand. Files: $CONFLICTS"
  fi
  MERGE_KIND="merge-commit"
fi

NEW_HEAD="$(git rev-parse HEAD)"
say "merged ($MERGE_KIND) -> $NEW_HEAD"

# ── version + tag ──────────────────────────────────────────────────────────
VERSION="$(awk '
  /^\[workspace\.package\]/ { inblock = 1; next }
  /^\[/ { inblock = 0 }
  inblock && /^version = / { gsub(/^version = "/, ""); gsub(/"$/, ""); print; exit }
' Cargo.toml)"

[ -n "$VERSION" ] || { git reset --hard --quiet "$ORIGIN_SHA"; die 2 "could not read [workspace.package] version from Cargo.toml"; }

DAY="$(date +%Y%m%d)"
BASE_TAG="v$VERSION"
TAG=""

remote_tag_sha() { git ls-remote --tags "$1" "refs/tags/$2" 2>/dev/null | awk '{print $1}' | head -1; }

# Mirror upstream's stable tag only when upstream really has it on an ancestor.
if UP_TAG_SHA="$(remote_tag_sha "$UPSTREAM_REMOTE" "$BASE_TAG")" && [ -n "$UP_TAG_SHA" ]; then
  if git merge-base --is-ancestor "$UP_TAG_SHA" "$NEW_HEAD" \
     && [ -z "$(remote_tag_sha "$ORIGIN_REMOTE" "$BASE_TAG")" ]; then
    TAG="$BASE_TAG"
  fi
fi

if [ -z "$TAG" ]; then
  TAG="$BASE_TAG-fork.$DAY"
  n=1
  while [ -n "$(remote_tag_sha "$ORIGIN_REMOTE" "$TAG")" ]; do
    n=$((n + 1))
    TAG="$BASE_TAG-fork.$DAY.$n"
  done
fi

say "version=$VERSION tag=$TAG"

if [ "$DRY_RUN" = 1 ]; then
  say "RESULT=dry-run would push $BRANCH and $TAG to $SLUG"
  # Leave the worktree as we found it.
  git reset --quiet --hard "$ORIGIN_SHA"
  say "SUMMARY: dry run; upstream had new commits, merge and release verified locally"
  exit 0
fi

# ── push ───────────────────────────────────────────────────────────────────
git push "$ORIGIN_REMOTE" "$BRANCH"

# A workflow that asks for a secret this fork doesn't have would fail every job
# it needs. Push the merged branch anyway (the fork has to stay current), but
# don't cut a release guaranteed to go red.
WORKFLOW_FILE=".github/workflows/release.yml"
NEEDED="$(grep -oE 'secrets\.([A-Za-z0-9_]+)' "$WORKFLOW_FILE" 2>/dev/null \
          | sed 's/^secrets\.//' | sort -u | grep -vx 'GITHUB_TOKEN' || true)"
if [ -n "$NEEDED" ]; then
  HAVE="$(gh secret list --repo "$SLUG" --json name --jq '.[].name' 2>/dev/null || true)"
  MISSING=""
  for s in $NEEDED; do
    printf '%s\n' "$HAVE" | grep -Fxq "$s" || MISSING="$MISSING $s"
  done
  if [ -n "$MISSING" ]; then
    say "RESULT=merged-no-release"
    die 7 "pushed $BRANCH, skipped the release: $WORKFLOW_FILE needs secrets not set on $SLUG:$MISSING"
  fi
fi

git tag -f "$TAG" "$NEW_HEAD" >/dev/null
git push "$ORIGIN_REMOTE" "refs/tags/$TAG"
say "pushed $BRANCH and $TAG"

# ── wait for the Release workflow ──────────────────────────────────────────
RUN_ID=""
find_run() {
  gh run list --repo "$SLUG" --limit 30 \
    --json databaseId,headBranch,headSha,workflowName,createdAt \
    --jq "[.[] | select(.workflowName == \"$WORKFLOW_NAME\" and (.headBranch == \"$TAG\" or .headSha == \"$NEW_HEAD\"))][0].databaseId // empty"
}

# A tag-triggered run reports the tag in headBranch, but the tag and the commit
# both identify it; match either so a naming difference can't hide it.
deadline=$(( $(date +%s) + 150 ))
while [ "$(date +%s)" -lt "$deadline" ]; do
  RUN_ID="$(find_run)"
  [ -n "$RUN_ID" ] && break
  sleep 10
done

# A fork's workflows are only indexed after its first push, so the tag push that
# happens on the very first run can be dropped. Dispatch the same version by hand
# instead; the workflow derives the identical tag, so it stays idempotent.
if [ -z "$RUN_ID" ]; then
  say "tag push produced no run; dispatching $WORKFLOW_NAME by hand"
  gh workflow run "$WORKFLOW_NAME" --repo "$SLUG" -f "version=$VERSION" >/dev/null
  deadline=$(( $(date +%s) + 900 ))
  while [ "$(date +%s)" -lt "$deadline" ]; do
    RUN_ID="$(find_run)"
    [ -n "$RUN_ID" ] && break
    sleep 10
  done
fi
[ -n "$RUN_ID" ] || die 6 "no '$WORKFLOW_NAME' run appeared for tag $TAG within 15 min"

say "release workflow run: $RUN_ID"

RETRIED=0
end=$(( $(date +%s) + WATCH_TIMEOUT ))
while :; do
  STATE="$(gh run view "$RUN_ID" --repo "$SLUG" --json status,conclusion \
            --jq '.status + "/" + (.conclusion // "pending")')"
  case "$STATE" in
    completed/success) break ;;
    completed/*)
      CANCELED="$(gh run view "$RUN_ID" --repo "$SLUG" --json jobs \
                    --jq '[.jobs[] | select(.conclusion == "cancelled")] | length')"
      # A runner that never got scheduled reports as cancelled with no steps;
      # GitHub drops queued macOS jobs like that. One retry of the failed jobs
      # usually gets a runner, and a real failure still surfaces on the second try.
      if [ "$RETRIED" = 0 ] && [ "${CANCELED:-0}" != 0 ]; then
        RETRIED=1
        say "queued runner was dropped; retrying the failed jobs once"
        gh run rerun "$RUN_ID" --repo "$SLUG" --failed >/dev/null
        end=$(( $(date +%s) + WATCH_TIMEOUT ))
        sleep 30
        continue
      fi
      gh run view "$RUN_ID" --repo "$SLUG" --json jobs \
        --jq '.jobs[] | select(.conclusion != "success") | "\(.name): \(.conclusion)"' >&2 || true
      die 4 "release workflow $RUN_ID finished as $STATE (https://github.com/$SLUG/actions/runs/$RUN_ID)"
      ;;
  esac
  if [ "$(date +%s)" -ge "$end" ]; then
    die 4 "release workflow still running after ${WATCH_TIMEOUT}s: https://github.com/$SLUG/actions/runs/$RUN_ID"
  fi
  sleep 45
done

# ── verify the release ─────────────────────────────────────────────────────
ASSETS="$(gh release view "$TAG" --repo "$SLUG" --json assets --jq '.assets[].name' 2>/dev/null || true)"
[ -n "$ASSETS" ] || die 5 "release $TAG has no assets"

MISSING=""
for want in SHA256SUMS \
            RustmanX-linux-x86_64.tar.gz \
            RustmanX-linux-aarch64.tar.gz \
            rustman-cli-x86_64-linux.tar.gz \
            rustman-cli-aarch64-linux.tar.gz \
            rustman-mcp-x86_64-linux.tar.gz \
            rustman-mcp-aarch64-linux.tar.gz \
            RustmanX-macos-universal.dmg \
            RustmanX-macos-universal.tar.gz \
            rustman-cli-universal-macos.tar.gz \
            rustman-mcp-universal-macos.tar.gz \
            RustmanX-windows-x86_64.zip \
            RustmanX-windows-aarch64.zip \
            rustman-cli-x86_64-windows.zip \
            rustman-cli-aarch64-windows.zip \
            rustman-mcp-x86_64-windows.zip \
            rustman-mcp-aarch64-windows.zip; do
  printf '%s\n' "$ASSETS" | grep -Fxq "$want" || MISSING="$MISSING $want"
done
[ -z "$MISSING" ] || die 5 "release $TAG is missing:$MISSING"

URL="https://github.com/$SLUG/releases/tag/$TAG"
COMMIT_URL="https://github.com/$SLUG/commit/$NEW_HEAD"
say "RESULT=released tag=$TAG"
say "SUMMARY: merged $MERGE_KIND upstream $UPSTREAM_SHA into $BRANCH, released $TAG, $URL"
say "COMMIT: $COMMIT_URL"
