#!/usr/bin/env bash
#
# Daily upstream sync + release for the local RustmanX fork.
#
#   upstream (rust-man-org/rustman, master)  →  origin (misswell/rustman, master)
#
# What it does, in order, and stops dead at the first real failure:
#   1. Refuses to run on a dirty worktree or a parallel run (lock dir).
#   2. Fetches both remotes. "New upstream work" means commits reachable from
#      upstream/master but not from master. A fork that runs ahead of upstream
#      is the normal state and must not look like new upstream work, so the
#      comparison is by ancestry, never by "the two heads differ".
#   3. No such commits → RESULT=noop, nothing pushed, nothing released.
#   4. Otherwise merges upstream/master into master (fast-forward when possible,
#      merge commit when the fork has its own commits). A conflict aborts the
#      merge and exits 3 — this script never resolves conflicts itself. The
#      daily automation hands exit 3 to an agent, which resolves semantically,
#      runs the full local preflight, commits the merge and then calls --resume.
#   5. Derives the release tag from the merged Cargo.toml version:
#        v<version>            when upstream itself has that tag on an ancestor
#                              commit (we mirror its stable release)
#        v<version>-fork.<day> otherwise (date-stamped, never collides)
#      A `-fork.` tag is not a beta tag, so the Release workflow publishes it
#      rather than keeping it a prerelease.
#   6. Pushes master and the tag, which triggers .github/workflows/release.yml.
#   7. Waits for that run (default 60 min; one retry when a queued runner was
#      dropped), then verifies every asset the updater and the downloads page
#      need.
#
# Usage:  scripts/daily-upstream-sync.sh [--dry-run | --resume]
#
# --resume: skip the merge and publish the current HEAD (master must already
#           contain upstream/master; used after an agent resolved a conflict
#           by hand and committed the merge). Idempotent: no-ops when HEAD is
#           already on origin/master.
#
# Env overrides: RUSTMAN_REPO, UPSTREAM_REMOTE, ORIGIN_REMOTE, BRANCH,
#                RUSTMAN_SLUG, WATCH_TIMEOUT (seconds).
#
# Exit codes: 0 done/no-op, 2 preflight, 3 merge conflict, 4 workflow failed,
#             5 release assets missing, 6 workflow never appeared.
#
# Secrets: the Release workflow fails fast when one of the six Developer ID /
# Apple ID secrets is missing, and treats APPLE_API_KEY, APPLE_API_KEY_ID and
# APPLE_API_ISSUER as optional (API-key notarization when all three exist). This
# script only reports what is unset; it never blocks a merge because of it.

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
RESUME=0
case "${1:-}" in
  --dry-run) DRY_RUN=1 ;;
  --resume) RESUME=1 ;;
  "") ;;
  *) echo "usage: $0 [--dry-run | --resume]" >&2; exit 2 ;;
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

CURRENT_BRANCH="$(git rev-parse --abbrev-ref HEAD)"
if [ "$CURRENT_BRANCH" != "$BRANCH" ]; then
  git checkout --quiet "$BRANCH"
fi
HEAD_BEFORE="$(git rev-parse HEAD)"

UPSTREAM_SHA="$(git rev-parse "$UPSTREAM_REMOTE/$BRANCH")"
ORIGIN_SHA="$(git rev-parse "$ORIGIN_REMOTE/$BRANCH" 2>/dev/null || echo none)"
NEW_UPSTREAM="$(git rev-list --count "$HEAD_BEFORE..$UPSTREAM_SHA")"
BEHIND_ORIGIN="$(git rev-list --count "$HEAD_BEFORE..$ORIGIN_REMOTE/$BRANCH" 2>/dev/null || echo 0)"

say "upstream $UPSTREAM_REMOTE/$BRANCH = $UPSTREAM_SHA"
say "origin   $ORIGIN_REMOTE/$BRANCH = $ORIGIN_SHA"
say "commits in upstream not in $BRANCH = $NEW_UPSTREAM, commits behind origin = $BEHIND_ORIGIN"

if [ "$RESUME" = 1 ]; then
  # The conflict was resolved by an agent and committed on master already;
  # only the publish half is left. Refuse anything that is not a real merge.
  [ "$CURRENT_BRANCH" = "$BRANCH" ] \
    || die 2 "--resume expects $BRANCH checked out; current branch is $CURRENT_BRANCH"
  git merge-base --is-ancestor "$UPSTREAM_SHA" HEAD \
    || die 2 "$UPSTREAM_REMOTE/$BRANCH ($UPSTREAM_SHA) is not merged into HEAD; resolve and commit the merge first"
  if git merge-base --is-ancestor HEAD "$ORIGIN_REMOTE/$BRANCH" 2>/dev/null; then
    say "RESULT=noop reason=already-published"
    say "SUMMARY: HEAD $HEAD_BEFORE is already on $ORIGIN_REMOTE/$BRANCH; nothing pushed, nothing released"
    exit 0
  fi
  if [ "$BEHIND_ORIGIN" != 0 ]; then
    if ! git merge --no-edit "$ORIGIN_REMOTE/$BRANCH" >/dev/null 2>&1; then
      CONFLICTS="$(git diff --name-only --diff-filter=U | tr '\n' ' ')"
      git merge --abort
      die 3 "merge conflict with $ORIGIN_REMOTE/$BRANCH while resuming, merge aborted. Files: $CONFLICTS"
    fi
  fi
  MERGE_KIND="resumed-after-conflict-resolution"
else
  if [ "$NEW_UPSTREAM" = 0 ]; then
    # Still fast-forward to origin if someone else pushed; that is not a release.
    if [ "$BEHIND_ORIGIN" != 0 ]; then
      git merge --quiet --ff-only "$ORIGIN_REMOTE/$BRANCH"
      say "RESULT=noop reason=upstream-has-nothing-new"
      say "SUMMARY: fast-forwarded to $ORIGIN_REMOTE/$BRANCH $ORIGIN_SHA; no new upstream commits, nothing released"
      exit 0
    fi
    say "RESULT=noop reason=upstream-has-nothing-new"
    say "SUMMARY: upstream $UPSTREAM_SHA contributes 0 commits to $BRANCH; nothing merged, nothing released"
    exit 0
  fi

  # ── merge ─────────────────────────────────────────────────────────────────
  if [ "$BEHIND_ORIGIN" != 0 ]; then
    git merge --quiet --ff-only "$ORIGIN_REMOTE/$BRANCH"
  fi

  MERGE_KIND="merge-or-fast-forward"
  if git merge-base --is-ancestor "$UPSTREAM_SHA" HEAD; then
    MERGE_KIND="already-contains-upstream"
  elif ! git merge --no-edit "$UPSTREAM_SHA" >/dev/null 2>&1; then
    CONFLICTS="$(git diff --name-only --diff-filter=U | tr '\n' ' ')"
    git merge --abort
    die 3 "merge conflict, merge aborted; resolve by hand. Files: $CONFLICTS"
  fi
fi
NEW_HEAD="$(git rev-parse HEAD)"
say "merged ($MERGE_KIND) -> $NEW_HEAD"

# ── version + tag ──────────────────────────────────────────────────────────
VERSION="$(awk '
  /^\[workspace\.package\]/ { inblock = 1; next }
  /^\[/ { inblock = 0 }
  inblock && /^version = / { gsub(/^version = "/, ""); gsub(/"$/, ""); print; exit }
' Cargo.toml)"

[ -n "$VERSION" ] || { git reset --hard --quiet "$HEAD_BEFORE"; die 2 "could not read [workspace.package] version from Cargo.toml"; }

DAY="$(date +%Y%m%d)"
BASE_TAG="v$VERSION"
TAG=""

remote_tag_sha() { git ls-remote --tags "$1" "refs/tags/$2" 2>/dev/null | awk '{print $1}' | head -1; }

# Mirror upstream's stable tag only when upstream really has it on an ancestor
# commit and the fork has not published it yet.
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
  git reset --quiet --hard "$HEAD_BEFORE"
  say "SUMMARY: dry run; upstream has $NEW_UPSTREAM new commit(s), merge and tag math verified locally"
  exit 0
fi

# ── push ───────────────────────────────────────────────────────────────────
git push "$ORIGIN_REMOTE" "$BRANCH"

# Informational only: the workflow itself refuses to publish without the six
# Developer ID / Apple ID secrets, and treats the API-key trio as optional.
HAVE_SECRETS="$(gh secret list --repo "$SLUG" --json name --jq '.[].name' 2>/dev/null || true)"
MISSING_MANDATORY=""
for s in APPLE_CERTIFICATE_P12 APPLE_CERTIFICATE_PASSWORD APPLE_DEVELOPER_ID \
         APPLE_TEAM_ID APPLE_ID APPLE_APP_SPECIFIC_PASSWORD; do
  printf '%s\n' "$HAVE_SECRETS" | grep -Fxq "$s" || MISSING_MANDATORY="$MISSING_MANDATORY $s"
done
if [ -n "$MISSING_MANDATORY" ]; then
  say "note: signing secrets unset on $SLUG:$MISSING_MANDATORY (the macOS job will fail fast)"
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

deadline=$(( $(date +%s) + 150 ))
while [ "$(date +%s)" -lt "$deadline" ]; do
  RUN_ID="$(find_run)"
  [ -n "$RUN_ID" ] && break
  sleep 10
done

# The tag push is the documented trigger; dispatch the same version by hand if
# nothing appeared, which stays idempotent because the workflow derives the tag
# from the version it is given.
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
need() { printf '%s\n' "$ASSETS" | grep -Eq "$1" || MISSING="$MISSING $2"; }

# Match by shape, not by exact filename: the app and its archives have been
# renamed before, and the workflow derives asset names from the crate name.
need '^SHA256SUMS$'                                  'SHA256SUMS'
need 'RustmanX-linux-x86_64\.tar\.gz$'             'linux-x86_64 archive'
need 'RustmanX-linux-aarch64\.tar\.gz$'            'linux-aarch64 archive'
need 'RustmanX-linux-x86_64\.AppImage$'             'linux-x86_64 AppImage'
need 'RustmanX-linux-aarch64\.AppImage$'            'linux-aarch64 AppImage'
need 'RustmanX-linux-x86_64\.AppImage\.zsync$'     'linux-x86_64 AppImage zsync'
need 'RustmanX-linux-aarch64\.AppImage\.zsync$'    'linux-aarch64 AppImage zsync'
need 'RustmanX-macos-universal\.dmg$'               'macos-universal.dmg'
need 'RustmanX-macos-universal\.tar\.gz$'           'macos-universal.tar.gz'
need 'RustmanX-windows-x86_64\.zip$'                'windows-x86_64 zip'
need 'RustmanX-windows-aarch64\.zip$'               'windows-aarch64 zip'
need 'RustmanX-.*-setup-x86_64\.exe$'               'windows-x86_64 setup installer'
need 'RustmanX-.*-setup-aarch64\.exe$'              'windows-aarch64 setup installer'
need 'cli-x86_64-linux\.tar\.gz$'                    'cli linux x86_64'
need 'cli-aarch64-linux\.tar\.gz$'                   'cli linux aarch64'
need 'cli-universal-macos\.tar\.gz$'                 'cli macos universal'
need 'cli-x86_64-windows\.zip$'                      'cli windows x86_64'
need 'cli-aarch64-windows\.zip$'                     'cli windows aarch64'
need 'mcp-x86_64-linux\.tar\.gz$'                    'mcp linux x86_64'
need 'mcp-aarch64-linux\.tar\.gz$'                   'mcp linux aarch64'
need 'mcp-universal-macos\.tar\.gz$'                 'mcp macos universal'
need 'mcp-x86_64-windows\.zip$'                      'mcp windows x86_64'
need 'mcp-aarch64-windows\.zip$'                     'mcp windows aarch64'
[ -z "$MISSING" ] || die 5 "release $TAG is missing:$MISSING (assets: $(printf '%s ' $ASSETS))"

URL="https://github.com/$SLUG/releases/tag/$TAG"
COMMIT_URL="https://github.com/$SLUG/commit/$NEW_HEAD"
say "RESULT=released tag=$TAG"
say "SUMMARY: merged $MERGE_KIND $NEW_UPSTREAM upstream commit(s) $UPSTREAM_SHA into $BRANCH, released $TAG, $URL"
say "COMMIT: $COMMIT_URL"
