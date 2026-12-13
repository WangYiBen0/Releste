#!/usr/bin/env bash
#
# Releste commit-message check (AGENTS.md 5.3).
#
# Installed on the `commit-msg` stage (nix/hooks.nix); git passes the path of
# the message file as the only argument. With no argument (for example a
# `nix flake check` run) there is nothing to validate.
#
# Rules:
#   - Conventional Commits: `type(scope)!: summary`
#   - type: build chore ci docs feat fix perf refactor revert style test
#   - scope: optional, lowercase, comma-separated for several crates/modules
#   - subject: <= 72 characters, no trailing period
#
# Exempt: merge commits, git-generated `Revert "..."` and the temporary
# `fixup!` / `squash!` / `amend!` subjects produced by `git commit --fixup`
# and friends (they are squashed before review).

set -euo pipefail

if [ "$#" -eq 0 ]; then
  exit 0
fi

msg_file=$1
if [ ! -f "$msg_file" ]; then
  echo "commit-msg: not a file: $msg_file" >&2
  exit 1
fi

subject=$(sed -n '1p' "$msg_file")
# Trim trailing whitespace (and a stray CR from a CRLF editor).
subject=${subject%"${subject##*[![:space:]]}"}

case "$subject" in
  Merge\ * | Revert\ \"* | fixup!\ * | squash!\ * | amend!\ *)
    exit 0
    ;;
esac

fail() {
  echo "commit-msg: $1" >&2
  echo "  subject: $subject" >&2
  echo "  AGENTS.md 5.3 expects: type(scope): imperative summary" >&2
  echo "    type:    build chore ci docs feat fix perf refactor revert style test" >&2
  echo "    scope:   optional; the affected crate/module, comma-separated" >&2
  echo "    summary: 72 characters max, no trailing period" >&2
  exit 1
}

if [ -z "$subject" ]; then
  fail "empty subject"
fi

if [ "${#subject}" -gt 72 ]; then
  fail "subject is ${#subject} characters; the limit is 72"
fi

case "$subject" in
  *.)
    fail "subject ends with a period"
    ;;
esac

types='build|chore|ci|docs|feat|fix|perf|refactor|revert|style|test'
pattern="^(${types})(\([a-z0-9][a-z0-9_-]*(,[a-z0-9][a-z0-9_-]*)*\))?!?: .+$"
if ! printf '%s\n' "$subject" | grep -Eq "$pattern"; then
  fail "not a Conventional Commit"
fi
