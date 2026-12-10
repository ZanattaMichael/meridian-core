#!/usr/bin/env bash
# Tests setup-runner.sh's --check and argument handling against stand-in
# binaries. Installs nothing and needs no root.
#
#   tools/lab/test-setup-runner.sh
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/setup-runner.sh"
bin="$(mktemp -d)"
trap 'rm -rf "$bin"' EXIT
failed=0

stub() {
  # stub NAME OUTPUT: a binary that prints OUTPUT whatever it is asked
  printf '#!/bin/sh\necho "%s"\n' "$2" > "$bin/$1"
  chmod +x "$bin/$1"
}

expect() {
  # expect DESCRIPTION WANTED_EXIT PATTERN -- ARGS...
  desc="$1" want="$2" pattern="$3"
  shift 4
  set +e
  out="$(PATH="$bin:$PATH" "$script" "$@" 2>&1)"
  got=$?
  set -e
  if [ "$got" -ne "$want" ] || ! printf '%s' "$out" | grep -qE "$pattern"; then
    printf 'FAIL  %s: exit %s, wanted %s and /%s/\n%s\n' "$desc" "$got" "$want" "$pattern" "$out"
    failed=$((failed + 1))
  else
    printf 'ok    %s\n' "$desc"
  fi
}

stub kind "kind v0.33.0 go1.26.7 linux/amd64"
stub terraform "Terraform v1.9.0"

expect "a component at its pin passes" 0 '^ok +kind' -- --check --only kind
expect "a component off its pin fails --check" 1 '^OLD +terraform +has Terraform v1\.9\.0, wanted 1\.17\.3' -- --check --only kind,terraform
expect "an unknown --only name is refused" 1 'unknown component: terrafrom' -- --check --only terrafrom
expect "an unknown --skip name is refused" 1 'unknown component: bogus' -- --dry-run --skip az,bogus
if [ "$(id -u)" -ne 0 ]; then
  expect "the root hint repeats the arguments" 1 'sudo .*setup-runner\.sh --only kind' -- --only kind
fi

[ "$failed" -eq 0 ] || exit 1
