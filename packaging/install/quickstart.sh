#!/bin/sh
# The Meridian quick start, for Linux, macOS and the cloud shells (AWS
# CloudShell, Azure Cloud Shell, Google Cloud Shell):
#
#   curl -fsSL https://github.com/ZanattaMichael/meridian-core/releases/latest/download/quickstart.sh | sh -s -- aws
#
# The first argument is where the starter resource is made: aws, azure, gcp,
# or local (a file on this machine; no cloud account needed). The second,
# optional, is the directory to write the project into (meridian-quickstart).
#
# It installs Meridian with install.sh, uses terraform or tofu when one is on
# PATH and otherwise installs OpenTofu beside Meridian, writes the starter
# project with `meridian init`, and checks it with `meridian doctor`. It
# needs no root. It signs in to nothing and stores no credential: the cloud
# is reached with the sign-in the shell already has.
#
# Settings, all optional, read from the environment, beside install.sh's own
# (MERIDIAN_VERSION, MERIDIAN_INSTALL_DIR, MERIDIAN_VERIFY,
# MERIDIAN_DOWNLOAD_BASE):
#
#   MERIDIAN_SKIP_INSTALL   1 to use the meridian already on PATH.
#   MERIDIAN_TOFU_VERSION   the OpenTofu to install when neither terraform
#                           nor tofu is on PATH. Default: 1.11.5
#   MERIDIAN_TOOLS_DIR      where it goes. Default: $HOME/.meridian/tools

set -eu

REPOSITORY="ZanattaMichael/meridian-core"

say() { printf '%s\n' "$*"; }
fail() {
    printf 'quickstart.sh: %s\n' "$*" >&2
    exit 1
}
have() { command -v "$1" >/dev/null 2>&1; }

cloud="${1:-}"
dir="${2:-meridian-quickstart}"
case "$cloud" in
aws | azure | gcp | local) ;;
*) fail "say where to make the starter resource: aws, azure, gcp or local (no cloud account needed)" ;;
esac

download() {
    if have curl; then
        curl --fail --silent --show-error --location --proto '=https' --output "$2" "$1"
    elif have wget; then
        wget --quiet --output-document="$2" "$1"
    else
        fail "curl or wget is needed to download"
    fi
}

sha256_of() {
    if have sha256sum; then
        sha256sum "$1" | cut -d' ' -f1
    elif have shasum; then
        shasum -a 256 "$1" | cut -d' ' -f1
    else
        fail "sha256sum or shasum is needed to check the download"
    fi
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# 1. Meridian.
install_dir="${MERIDIAN_INSTALL_DIR:-$HOME/.meridian/bin}"
if [ "${MERIDIAN_SKIP_INSTALL:-}" = 1 ]; then
    have meridian || fail "MERIDIAN_SKIP_INSTALL=1, and there is no meridian on PATH"
    meridian="$(command -v meridian)"
else
    if [ -n "${MERIDIAN_DOWNLOAD_BASE:-}" ]; then
        installer="${MERIDIAN_DOWNLOAD_BASE%/}/install.sh"
    elif [ -n "${MERIDIAN_VERSION:-}" ]; then
        installer="https://github.com/$REPOSITORY/releases/download/v${MERIDIAN_VERSION#v}/install.sh"
    else
        installer="https://github.com/$REPOSITORY/releases/latest/download/install.sh"
    fi
    case "$installer" in
    https://*) download "$installer" "$work/install.sh" ;;
    *) cp "$installer" "$work/install.sh" ;;
    esac
    MERIDIAN_INSTALL_DIR="$install_dir" sh "$work/install.sh"
    meridian="$install_dir/meridian"
fi
"$meridian" init --help >/dev/null 2>&1 ||
    fail "this meridian ($("$meridian" --version)) has no init command; set MERIDIAN_VERSION to a newer release"

# 2. The tool: terraform or tofu, whichever is here, or OpenTofu installed
# beside Meridian, checked against its release's checksums.
tool=""
if have terraform; then
    say "Using $(command -v terraform)"
elif have tofu; then
    tool="tofu"
    say "Using $(command -v tofu)"
else
    version="${MERIDIAN_TOFU_VERSION:-1.11.5}"
    tools_dir="${MERIDIAN_TOOLS_DIR:-$HOME/.meridian/tools}"
    case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    *) fail "no OpenTofu build for $(uname -s); install terraform or tofu yourself" ;;
    esac
    case "$(uname -m)" in
    x86_64 | amd64) arch=amd64 ;;
    arm64 | aarch64) arch=arm64 ;;
    *) fail "no OpenTofu build for a $(uname -m) processor; install terraform or tofu yourself" ;;
    esac
    if [ -x "$tools_dir/tofu" ] && [ "$("$tools_dir/tofu" version 2>/dev/null | head -n 1)" = "OpenTofu v$version" ]; then
        say "Using OpenTofu $version in $tools_dir"
    else
        have unzip || fail "unzip is needed to install OpenTofu; or install terraform or tofu yourself"
        zip="tofu_${version}_${os}_${arch}.zip"
        sums="tofu_${version}_SHA256SUMS"
        base="https://github.com/opentofu/opentofu/releases/download/v$version"
        say "Installing OpenTofu $version in $tools_dir"
        download "$base/$sums" "$work/$sums"
        download "$base/$zip" "$work/$zip"
        expected="$(awk -v name="$zip" '$2 == name { print $1 }' "$work/$sums")"
        [ -n "$expected" ] || fail "$sums does not list $zip"
        [ "$expected" = "$(sha256_of "$work/$zip")" ] ||
            fail "$zip does not match its checksum; nothing was installed"
        mkdir -p "$work/tofu" "$tools_dir"
        unzip -q "$work/$zip" -d "$work/tofu"
        cp -f "$work/tofu/tofu" "$tools_dir/tofu"
        chmod 755 "$tools_dir/tofu"
    fi
    tool="$tools_dir/tofu"
fi

# 3. The starter project. One that is already there is checked, not
# written again.
if [ -e "$dir/site.yaml" ]; then
    say ""
    say "$dir already holds a project; checking it. To write a new one, name another directory: sh -s -- $cloud my-project"
    (cd "$dir" && "$meridian" doctor) || true
    exit 0
fi
if [ -n "$tool" ]; then
    "$meridian" init --cloud "$cloud" --tool "$tool" "$dir"
else
    "$meridian" init --cloud "$cloud" "$dir"
fi

# 4. The check. A failed check is the next thing to fix, not the end of the
# script: doctor says how.
say ""
say "Checking the project with meridian doctor:"
(cd "$dir" && "$meridian" doctor) || true

say ""
case ":$PATH:" in
*":$(dirname "$meridian"):"*) ;;
*) say "Put meridian on your PATH first: export PATH=\"$(dirname "$meridian"):\$PATH\"" ;;
esac
say "Then: cd $dir && meridian plan site.yaml && meridian apply site.yaml"
say "Remove what it made with: meridian destroy site.yaml"
