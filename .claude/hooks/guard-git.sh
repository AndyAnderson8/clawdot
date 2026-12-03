#!/usr/bin/env bash
# Claude Code PreToolUse guard for the Bash tool. Blocks git/gh actions that violate
# docs/process/git-workflow.md. Exit 2 = block; stderr is shown to the agent.
# This is the first of several layers: git hooks (.githooks), CI, and server rules back it up.
#
# PERFORMANCE: this runs before every Bash tool call, and process creation is slow on Windows (about
# 150 ms each). It therefore uses only bash builtins (no grep, sed, tr, cat, or subshells) on the common
# path. Keep it that way: a regex match here costs microseconds, a spawned tool costs a tenth of a second.

IFS= read -r -d '' input || true

# Scan only the command text. The full payload carries unrelated fields (for example
# "permission_mode") whose contents must never be matched by the patterns below.
marker='"tool_input":{"command":"'
rest=${input#*"$marker"}
if [[ $rest == "$input" ]]; then
  cmd=$input
else
  cmd=""
  while :; do
    chunk=${rest%%\"*}
    if [[ $chunk == "$rest" ]]; then
      cmd+=$rest
      break
    fi
    cmd+=$chunk
    rest=${rest#*\"}
    # An odd number of trailing backslashes means the quote was escaped and the command goes on.
    t=$chunk
    n=0
    while [[ $t == *\\ ]]; do
      t=${t%\\}
      n=$((n + 1))
    done
    ((n % 2 == 0)) && break
    cmd+='"'
  done
fi
h=${cmd,,}
# Windows spells the programs git.exe and gh.exe (Git Bash runs either name); the rules below are written for the
# bare names, so match the .exe forms as the same commands.
h=${h//git.exe/git}
h=${h//gh.exe/gh}

block() {
  echo "BLOCKED by the ClawDot git-flow policy: $1" >&2
  echo "Read AGENTS.md and docs/process/git-workflow.md. If you believe this is wrong, ask the human instead of working around it." >&2
  exit 2
}
has() { [[ $h =~ $1 ]]; }

# Publishing a release is outward-facing and human-only (the script also needs an interactive terminal).
has 'scripts/release\.sh[[:space:]]+(publish|tag)' &&
  block "publishing a release is a human-only step. Run 'scripts/release.sh prepare', land the release branch into dev, then ask the human to run 'scripts/release.sh publish X.Y.Z' in a terminal."

# Only commands that touch git or gh are relevant. A quote or backslash after the name ('git' commit, "git" commit)
# still runs git, so it does not skip the rules either.
has '(^|[^a-z])(git|gh)[[:space:]"'\''\\]' || exit 0

cd "${CLAUDE_PROJECT_DIR:-.}" 2>/dev/null || true
# shellcheck source=scripts/lib-git.sh
. scripts/lib-git.sh 2>/dev/null || exit 0

# The current branch, read straight from .git/HEAD (no process spawn). Falls back to git for worktrees.
branch=""
if [[ -f .git/HEAD ]]; then
  read -r head <.git/HEAD
  case $head in
    "ref: refs/heads/"*) branch=${head#ref: refs/heads/} ;;
    *) branch="(detached)" ;;
  esac
else
  branch=$(current_branch)
fi

# 1. Never bypass hooks, signing, or identity controls.
has '(--no-verify|--no-gpg-sign|git[[:space:]]+commit[^|;&\]*[[:space:]]-[a-z]*n[a-z]*([[:space:]]|\\|"|$))' &&
  block "bypassing hooks (--no-verify / -n) is not allowed."
# Reading identity or hook settings (git config --get / --list) is fine; changing them is not.
reading_config=0
has 'git[[:space:]]+config[[:space:]]+(--get|--list|-l)' && reading_config=1
if [[ $reading_config -eq 0 ]] && has 'core\.hookspath|git[[:space:]]+config[^|;&\]*(user\.name|user\.email|user\.signingkey)'; then
  block "do not change git identity or hook configuration (read it with 'git config --get'). Commits are authored by the configured human only."
fi
has 'rm[^|;&\]*\.githooks|[[:space:]]-c[[:space:]]+(user\.(name|email)|core\.hookspath)|--author|git_(author|committer)_(name|email)' &&
  block "do not change git identity or hook configuration. Commits are authored by the configured human only."

# 2. No AI attribution anywhere.
has 'co-authored-by|generated (with|by)[^|;&\]*(claude|anthropic|chatgpt|openai|copilot|gemini|codex|cursor|aider|opencode)|noreply@anthropic\.com|claude\.ai/code|🤖' &&
  block "no AI attribution in commits or PRs. Commits are authored by the human identity only."

# 3. Shared-history protection.
has 'git[[:space:]]+push[^|;&\]*(--force|--mirror|[[:space:]]-f([[:space:]]|\\|"|$)|[[:space:]]\+[a-z])' &&
  block "force-pushing is not allowed."
has 'git[[:space:]]+push[^|;&\]*([[:space:]]|:|/)(main|dev)([[:space:]"\\]|$)' &&
  block "never push to main or dev directly. Use scripts/land.sh (dev) or scripts/release.sh (main)."
has 'git[[:space:]]+push[^|;&\]*(--delete|[[:space:]]:[a-z])' &&
  block "deleting remote branches by hand is not allowed; scripts/land.sh cleans up merged branches."
has 'git[[:space:]]+branch[^|;&\]*-d[^|;&\]*[[:space:]](main|dev)([[:space:]"\\]|$)' &&
  block "never delete main or dev."
has 'git[[:space:]]+(update-ref|branch[^|;&\]*(-f|--force))[^|;&\]*([[:space:]/](main|dev)([[:space:]"\\]|$)|integration/)' &&
  block "do not move main, dev, or integration branches by hand; scripts/land.sh does it after the gates."
has 'git[[:space:]]+tag[[:space:]]+(-[asdf]|[^-])' &&
  block "tags are created only by scripts/release.sh."
has 'gh[[:space:]]+(pr[[:space:]]+merge|release[[:space:]]+(create|delete)|repo[[:space:]]+(create|delete))' &&
  block "outward-facing GitHub actions require the human."

# 4. Branch discipline.
if has 'git[[:space:]]+(commit|merge|cherry-pick|revert|rebase|am)([[:space:]"\\]|$)'; then
  case "$branch" in
    main)
      block "never commit, merge, or rebase on main. Work on a branch; releases use scripts/release.sh."
      ;;
    dev)
      if has 'git[[:space:]]+commit'; then
        tiny_staged_ok ||
          block "direct commits to dev are only for ONE tiny change (max ${TINY_MAX_LINES} lines, ${TINY_MAX_FILES} files, already staged in a previous step). Create a branch: git switch -c feature/<name> (or bugfix/, docs/, chore/)."
      else
        block "on dev, integrate with scripts/land.sh; do not merge, rebase, or cherry-pick here."
      fi
      ;;
    integration/*)
      block "integration branches change only through scripts/land.sh <branch> --into $branch (or --update $branch); do not commit, merge, rebase, or cherry-pick on them."
      ;;
    *)
      if has 'git[[:space:]]+commit' && [[ $branch != "(detached)" ]] && ! valid_branch_name "$branch"; then
        block "branch '$branch' is not a valid git-flow name: (feature|bugfix|hotfix|release|docs|chore|spike)/<kebab-name>."
      fi
      ;;
  esac
fi
exit 0
