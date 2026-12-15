#!/usr/bin/env bash
# Tests setup-runner.sh's --check, its pin matching and its argument handling
# against stand-in binaries. Installs nothing and needs no root.
#
#   tools/lab/test-setup-runner.sh
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/setup-runner.sh"
bin="$(mktemp -d)"
trap 'rm -rf "$bin"' EXIT
failed=0

stub_answering() {
  # stub_answering NAME OUTPUT VERB: a binary that prints OUTPUT for VERB
  # (version or --version) and its usage otherwise, like the real tool, so a
  # script that asks the wrong question gets no version at all
  # shellcheck disable=SC2016 # ${1:-} is the stand-in's argument, not this one
  printf '#!/bin/sh\ncase "${1:-}" in\n%s) echo "%s" ;;\n*) echo "usage: %s" >&2; exit 1 ;;\nesac\n' \
    "$3" "$2" "$1" > "$bin/$1"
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

# The stand-ins answer only the version form, like the real tools: a script
# that runs `kind` with no arguments gets its usage text, not a version.
stub_answering kind "kind v0.33.0 go1.26.7 linux/amd64" version
stub_answering terraform "Terraform v1.9.0" version

expect "a component at its pin passes" 0 '^ok +kind +kind v0\.33\.0' -- --check --only kind
expect "a component off its pin fails --check" 1 '^OLD +terraform +has Terraform v1\.9\.0, wanted 1\.17\.3' -- --check --only kind,terraform

# A version that begins with the pin is not the pin: the match is a whole
# version, not a substring.
stub_answering terraform "Terraform v1.17.30" version
expect "a version that begins with the pin is off it" 1 '^OLD +terraform +has Terraform v1\.17\.30, wanted 1\.17\.3' -- --check --only terraform

# Nor is a version that carries on past the pin.
stub_answering terraform "Terraform v1.17.3.1" version
expect "a fourth version part is off the pin" 1 \
  '^OLD +terraform +has Terraform v1\.17\.3\.1, wanted 1\.17\.3' -- --check --only terraform
stub_answering terraform "Terraform v1.17.3-rc1" version
expect "a pre-release of the pin is off it" 1 \
  '^OLD +terraform +has Terraform v1\.17\.3-rc1, wanted 1\.17\.3' -- --check --only terraform

# A build of the pin is the release it builds, so it is at the pin.
stub_answering terraform "Terraform v1.17.3+ent" version
expect "a build of the pin is the pin" 0 \
  '^ok +terraform +Terraform v1\.17\.3\+ent' -- --check --only terraform

# KWOK is two binaries, pinned together: either one off the pin is the
# component off its pin.
stub_answering kwokctl "kwokctl v0.8.0" --version
stub_answering kwok "kwok version v0.7.0" --version
expect "one KWOK binary off its pin fails --check" 1 '^OLD +kwok +has kwok version v0\.7\.0, wanted 0\.8\.0' -- --check --only kwok
stub_answering kwok "kwok version v0.8.0" --version
expect "KWOK passes with both binaries at the pin" 0 '^ok +kwok +kwok version v0\.8\.0' -- --check --only kwok

# Neither KWOK row hides the other, and each judges its own binary: with
# kwokctl off its pin the kwok row is still reported, and it is not called old
# for its sibling's version.
stub_answering kwokctl "kwokctl v0.7.0" --version
stub_answering kwok "kwok version v0.8.0" --version
expect "kwokctl off its pin fails --check" 1 \
  '^OLD +kwokctl +has kwokctl v0\.7\.0, wanted 0\.8\.0' -- --check --only kwok
expect "the kwok row is reported when kwokctl is off its pin" 1 \
  '^ok +kwok +kwok version v0\.8\.0' -- --check --only kwok

expect "an unknown --only name is refused" 1 'unknown component: terrafrom' -- --check --only terrafrom
expect "an unknown --skip name is refused" 1 'unknown component: bogus' -- --dry-run --skip az,bogus
if [ "$(id -u)" -ne 0 ]; then
  expect "the root hint repeats the arguments" 1 'sudo .*setup-runner\.sh --only kind' -- --only kind
fi

[ "$failed" -eq 0 ] || exit 1
