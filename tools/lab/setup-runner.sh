#!/usr/bin/env bash
# Installs the substrates the lifecycle lab runs on, on one Ubuntu 24.04 host
# with KVM. Rerunnable: a component already at its pin is left alone.
#
#   tools/lab/setup-runner.sh                     install everything (as root)
#   tools/lab/setup-runner.sh --check             report each component, exit 1 if one is missing or off its pin
#   tools/lab/setup-runner.sh --dry-run           print what would be installed, change nothing
#   tools/lab/setup-runner.sh --only terraform,tofu
#   tools/lab/setup-runner.sh --skip az,aws,gcloud
#   tools/lab/setup-runner.sh --windows-iso FILE  where the Windows Server evaluation image is
#
# The pins below are the versions the lab is proven on. A bump is one edit
# here plus `--check` on the host, and `docs/contributing/lab-runner.md` lists
# them; that page also says why every endpoint is an Incus instance and why
# the DSC node is a Windows VM rather than a second runner.
#
# Nothing on this host holds a cloud credential, an SSH private key or a
# password: the lab's jobs obtain credentials from providers at run time
# (decision 0047), and this script writes no secret anywhere.
set -euo pipefail

# --- pins -------------------------------------------------------------------

KIND_VERSION="0.33.0"
K3D_VERSION="5.9.0"
KWOK_VERSION="0.8.0"
TERRAFORM_VERSION="1.17.3"
TOFU_VERSION="1.13.11"
PULUMI_VERSION="3.280.0"
PACKER_VERSION="1.16.3"
LOCALSTACK_VERSION="4.14.0"
GCLOUD_VERSION="595.0.0"

# The components, in install order. `localstack` is a Docker image; `windows`
# is the DSC VM's host-side hook and installs nothing by itself.
COMPONENTS="docker podman kind k3d kwok incus terraform tofu pulumi packer localstack az aws gcloud windows"

mode="install"
args="$*"
only=""
skip=""
windows_iso=""

usage() {
  awk 'NR > 1 && /^set -euo/{exit} NR > 1 {sub(/^# ?/, ""); print}' "$0"
}

die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

say() {
  printf '%s\n' "$*"
}

have() {
  command -v "$1" > /dev/null 2>&1
}

# Installers that unpack an archive set $work. This one trap removes the last
# one even when an installer dies part-way; a RETURN trap would fire on every
# nested function return and delete the archive mid-install.
work=""
trap 'if [ -n "${work:-}" ]; then rm -rf "$work"; fi' EXIT

# --- pins as a table, for --check and --dry-run ------------------------------

wanted() {
  case "$1" in
    kind) printf '%s' "$KIND_VERSION" ;;
    k3d) printf '%s' "$K3D_VERSION" ;;
    kwok | kwokctl) printf '%s' "$KWOK_VERSION" ;;
    terraform) printf '%s' "$TERRAFORM_VERSION" ;;
    tofu) printf '%s' "$TOFU_VERSION" ;;
    pulumi) printf '%s' "$PULUMI_VERSION" ;;
    packer) printf '%s' "$PACKER_VERSION" ;;
    localstack) printf '%s' "$LOCALSTACK_VERSION" ;;
    gcloud) printf '%s' "$GCLOUD_VERSION" ;;
    docker | az) printf 'vendor channel' ;;
    podman | incus) printf 'distribution channel' ;;
    aws) printf 'latest v2, unpinned' ;;
    windows) printf 'a Windows Server VM' ;;
  esac
}

source_of() {
  case "$1" in
    docker) printf 'download.docker.com/linux/ubuntu, docker-ce (channel)' ;;
    podman) printf 'ubuntu:noble, podman (channel)' ;;
    incus) printf 'ubuntu:noble, incus (channel)' ;;
    kind) printf 'github.com/kubernetes-sigs/kind v%s' "$KIND_VERSION" ;;
    k3d) printf 'github.com/k3d-io/k3d v%s' "$K3D_VERSION" ;;
    kwok) printf 'github.com/kubernetes-sigs/kwok v%s' "$KWOK_VERSION" ;;
    terraform) printf 'releases.hashicorp.com/terraform %s' "$TERRAFORM_VERSION" ;;
    tofu) printf 'github.com/opentofu/opentofu v%s' "$TOFU_VERSION" ;;
    pulumi) printf 'github.com/pulumi/pulumi v%s' "$PULUMI_VERSION" ;;
    packer) printf 'releases.hashicorp.com/packer %s' "$PACKER_VERSION" ;;
    localstack) printf 'docker.io/localstack/localstack:%s' "$LOCALSTACK_VERSION" ;;
    az) printf 'packages.microsoft.com/repos/azure-cli, azure-cli (channel)' ;;
    aws) printf 'awscli.amazonaws.com, awscli-exe (latest v2; recorded by --check)' ;;
    gcloud) printf 'dl.google.com/dl/cloudsdk %s' "$GCLOUD_VERSION" ;;
    windows) printf 'incus, from the evaluation image you supply' ;;
  esac
}

# pinned NAME: the component has a version this script checks. LocalStack's
# pin is its image tag, which --check inspects by name; kwokctl is one of
# KWOK's two binaries (see at_pin).
pinned() {
  case "$1" in
    kind | k3d | kwok | kwokctl | terraform | tofu | pulumi | packer | gcloud) return 0 ;;
    *) return 1 ;;
  esac
}

# pin_matches PIN TEXT: TEXT carries PIN. The match is anchored on both sides,
# so a longer version that begins with the pin — 1.17.30 for 1.17.3, or
# 0.33.01 for 0.33.0 — is not the pin, and neither is a version that carries
# on past it: 1.17.3.1 and 1.17.3-rc1 are not 1.17.3. A build of the pin,
# 1.17.3+ent, is the release it builds, so it is 1.17.3.
pin_matches() {
  printf '%s' "$2" | grep -qE "(^|[^0-9.])v?${1//./\\.}([^0-9.-]|\.([^0-9]|$)|$)"
}

# at_pin_word PIN COMMAND...: the command runs and reports PIN.
at_pin_word() {
  pin="$1"
  shift
  out="$("$@" 2>&1)" || return 1
  pin_matches "$pin" "$out"
}

# at_pin NAME: the component is installed and at its pin, judged by the version
# each one prints. KWOK ships two binaries: `kwok` here judges the kwok binary
# alone, so that binary's --check row is not failed by kwokctl, and
# `kwok-release` requires both, because kwokctl at the pin beside a leftover
# kwok from another release would otherwise let install_kwok skip the host.
at_pin() {
  case "$1" in
    kind) at_pin_word "$KIND_VERSION" kind version ;;
    k3d) at_pin_word "$K3D_VERSION" k3d version ;;
    kwok) at_pin_word "$KWOK_VERSION" kwok --version ;;
    kwok-release) at_pin_word "$KWOK_VERSION" kwokctl --version &&
      at_pin_word "$KWOK_VERSION" kwok --version ;;
    kwokctl) at_pin_word "$KWOK_VERSION" kwokctl --version ;;
    terraform) at_pin_word "$TERRAFORM_VERSION" terraform version ;;
    tofu) at_pin_word "$TOFU_VERSION" tofu version ;;
    pulumi) at_pin_word "$PULUMI_VERSION" pulumi version ;;
    packer) at_pin_word "$PACKER_VERSION" packer version ;;
    gcloud) at_pin_word "$GCLOUD_VERSION" gcloud --version ;;
    *) return 1 ;;
  esac
}

# --- package helpers --------------------------------------------------------

apt_prepare() {
  have apt-get || die "this script installs Ubuntu packages with apt-get"
  DEBIAN_FRONTEND=noninteractive apt-get update -qq
}

apt_install() {
  apt_prepare
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "$@"
}

download() {
  # download URL DEST
  curl -fsSL --retry 3 --retry-delay 2 -o "$2" "$1" || die "download failed: $1"
}

# A checksums file lists "<sha>  <file>" (HashiCorp, OpenTofu, kind) or the
# same with a leading "*" (GNU), and k3d lists "<sha>  _dist/<file>"; Pulumi is
# the same shape. Both orders and a path prefix are accepted rather than
# assumed.
checksum_for() {
  name="$1"
  file="$2"
  line="$(grep -E "(^|[[:space:]/])[*]?${name//./\\.}([[:space:]]|$)" "$file" | head -1)" || return 1
  [ -n "$line" ] || return 1
  first="$(printf '%s' "$line" | awk '{print $1}')"
  second="$(printf '%s' "$line" | awk '{print $2}')"
  if [ "${#first}" -eq 64 ]; then printf '%s' "$first"; else printf '%s' "$second"; fi
}

verify_file() {
  # verify_file NAME FILE EXPECTED_SHA
  got="$(sha256sum "$2" | cut -d' ' -f1)"
  [ "$got" = "$3" ] || die "$1: sha256 is $got, not the published $3"
}

install_binary() {
  # install_binary NAME SRC_URL CHECKSUMS_URL ASSET
  name="$1"
  url="$2"
  sums="$3"
  asset="$4"
  work="$(mktemp -d)"
  download "$url" "$work/$asset"
  download "$sums" "$work/checksums"
  want="$(checksum_for "$asset" "$work/checksums")" || die "$name: no checksum for $asset in $sums"
  verify_file "$name" "$work/$asset" "$want"
  install -m 0755 "$work/$asset" "/usr/local/bin/$name"
  rm -rf "$work"
}

install_zip_binary() {
  # install_zip_binary NAME SRC_URL CHECKSUMS_URL ASSET INNER
  name="$1"
  url="$2"
  sums="$3"
  asset="$4"
  inner="$5"
  have unzip || apt_install unzip
  work="$(mktemp -d)"
  download "$url" "$work/$asset"
  download "$sums" "$work/checksums"
  want="$(checksum_for "$asset" "$work/checksums")" || die "$name: no checksum for $asset in $sums"
  verify_file "$name" "$work/$asset" "$want"
  unzip -q -o "$work/$asset" -d "$work/out"
  install -m 0755 "$work/out/$inner" "/usr/local/bin/$name"
  rm -rf "$work"
}

# --- components -------------------------------------------------------------

install_docker() {
  if have docker; then
    say "docker present: $(docker --version)"
    return
  fi
  apt_prepare
  have curl || apt_install curl
  have gnupg || apt_install gnupg
  install -m 0755 -d /etc/apt/keyrings
  download https://download.docker.com/linux/ubuntu/gpg /etc/apt/keyrings/docker.asc
  chmod a+r /etc/apt/keyrings/docker.asc
  # shellcheck disable=SC1091
  . /etc/os-release
  printf 'deb [arch=%s signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/ubuntu %s stable\n' \
    "$(dpkg --print-architecture)" "$VERSION_CODENAME" > /etc/apt/sources.list.d/docker.list
  DEBIAN_FRONTEND=noninteractive apt-get update -qq
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin
  systemctl enable --now docker
}

install_podman() {
  if have podman; then
    say "podman present: $(podman --version)"
    return
  fi
  apt_install podman
}

install_kind() {
  if at_pin kind; then
    say "kind at its pin: $(kind version)"
    return
  fi
  base="https://github.com/kubernetes-sigs/kind/releases/download/v$KIND_VERSION"
  install_binary kind "$base/kind-linux-amd64" "$base/kind-linux-amd64.sha256sum" kind-linux-amd64
}

install_k3d() {
  if at_pin k3d; then
    say "k3d at its pin: $(k3d version | head -1)"
    return
  fi
  base="https://github.com/k3d-io/k3d/releases/download/v$K3D_VERSION"
  install_binary k3d "$base/k3d-linux-amd64" "$base/checksums.txt" k3d-linux-amd64
}

install_kwok() {
  # Both binaries, so a host holding one of them from another release is
  # replaced rather than skipped.
  if at_pin kwok-release; then
    say "kwok at its pin: $(kwokctl --version), $(kwok --version)"
    return
  fi
  # KWOK publishes no checksums file: not verified, only run.
  base="https://github.com/kubernetes-sigs/kwok/releases/download/v$KWOK_VERSION"
  work="$(mktemp -d)"
  download "$base/kwokctl-linux-amd64" "$work/kwokctl"
  download "$base/kwok-linux-amd64" "$work/kwok"
  install -m 0755 "$work/kwokctl" /usr/local/bin/kwokctl
  install -m 0755 "$work/kwok" /usr/local/bin/kwok
  rm -rf "$work"
  at_pin kwok-release || die "kwok does not report $KWOK_VERSION after install"
}

install_incus() {
  if have incus; then
    say "incus present: $(incus --version)"
  else
    apt_install incus
  fi
  # A minimal, non-interactive initialisation: a default storage pool and
  # bridge, which is all the lab's SSH endpoints need. The default profile
  # exists before init, so a storage pool is the sign it has run.
  if ! incus storage list -f csv 2> /dev/null | grep -q .; then
    incus admin init --minimal || die "incus admin init failed; initialise it by hand and re-run --check"
  fi
  if [ -n "${SUDO_USER:-}" ]; then
    # The runner's user talks to Incus over its socket; the group is
    # incus-admin on Ubuntu 24.04.
    usermod -aG incus-admin "$SUDO_USER" || true
    say "added $SUDO_USER to incus-admin (log out and in for it to apply)"
  fi
}

install_terraform() {
  if at_pin terraform; then
    say "terraform at its pin: $(terraform version | head -1)"
    return
  fi
  base="https://releases.hashicorp.com/terraform/$TERRAFORM_VERSION"
  install_zip_binary terraform "$base/terraform_${TERRAFORM_VERSION}_linux_amd64.zip" \
    "$base/terraform_${TERRAFORM_VERSION}_SHA256SUMS" "terraform_${TERRAFORM_VERSION}_linux_amd64.zip" terraform
}

install_tofu() {
  if at_pin tofu; then
    say "tofu at its pin: $(tofu version | head -1)"
    return
  fi
  base="https://github.com/opentofu/opentofu/releases/download/v$TOFU_VERSION"
  asset="tofu_${TOFU_VERSION}_linux_amd64.tar.gz"
  work="$(mktemp -d)"
  download "$base/$asset" "$work/$asset"
  download "$base/tofu_${TOFU_VERSION}_SHA256SUMS" "$work/checksums"
  want="$(checksum_for "$asset" "$work/checksums")" || die "tofu: no checksum for $asset"
  verify_file tofu "$work/$asset" "$want"
  tar -C "$work" -xzf "$work/$asset" tofu
  install -m 0755 "$work/tofu" /usr/local/bin/tofu
  rm -rf "$work"
}

install_pulumi() {
  if at_pin pulumi; then
    say "pulumi at its pin: $(pulumi version)"
    return
  fi
  base="https://github.com/pulumi/pulumi/releases/download/v$PULUMI_VERSION"
  asset="pulumi-v${PULUMI_VERSION}-linux-x64.tar.gz"
  work="$(mktemp -d)"
  download "$base/$asset" "$work/$asset"
  download "$base/pulumi-${PULUMI_VERSION}-checksums.txt" "$work/checksums"
  want="$(checksum_for "$asset" "$work/checksums")" || die "pulumi: no checksum for $asset"
  verify_file pulumi "$work/$asset" "$want"
  tar -C "$work" -xzf "$work/$asset"
  install -m 0755 "$work/pulumi/pulumi" /usr/local/bin/pulumi
  rm -rf "$work"
}

install_packer() {
  if at_pin packer; then
    say "packer at its pin: $(packer version | head -1)"
    return
  fi
  base="https://releases.hashicorp.com/packer/$PACKER_VERSION"
  install_zip_binary packer "$base/packer_${PACKER_VERSION}_linux_amd64.zip" \
    "$base/packer_${PACKER_VERSION}_SHA256SUMS" "packer_${PACKER_VERSION}_linux_amd64.zip" packer
}

install_localstack() {
  have docker || die "localstack needs Docker; install docker first"
  if docker image inspect "localstack/localstack:$LOCALSTACK_VERSION" > /dev/null 2>&1; then
    say "localstack present: localstack/localstack:$LOCALSTACK_VERSION"
    return
  fi
  docker pull "localstack/localstack:$LOCALSTACK_VERSION"
}

install_az() {
  if have az; then
    say "az present: $(az --version | head -1)"
    return
  fi
  apt_prepare
  have gnupg || apt_install gnupg
  install -m 0755 -d /etc/apt/keyrings
  curl -fsSL https://packages.microsoft.com/keys/microsoft.asc \
    | gpg --dearmor --yes -o /etc/apt/keyrings/microsoft.gpg || die "could not fetch the Microsoft signing key"
  chmod a+r /etc/apt/keyrings/microsoft.gpg
  # shellcheck disable=SC1091
  codename="$(. /etc/os-release && echo "$VERSION_CODENAME")"
  printf 'deb [arch=%s signed-by=/etc/apt/keyrings/microsoft.gpg] https://packages.microsoft.com/repos/azure-cli/ %s main\n' \
    "$(dpkg --print-architecture)" "$codename" \
    > /etc/apt/sources.list.d/azure-cli.list
  DEBIAN_FRONTEND=noninteractive apt-get update -qq
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends azure-cli
}

install_aws() {
  if have aws; then
    say "aws present: $(aws --version 2>&1)"
    return
  fi
  # Unpinned and not verified: the latest v2 installer. --check records the
  # version the host got.
  have unzip || apt_install unzip
  work="$(mktemp -d)"
  download https://awscli.amazonaws.com/awscli-exe-linux-x86_64.zip "$work/awscliv2.zip"
  unzip -q -o "$work/awscliv2.zip" -d "$work"
  "$work/aws/install" --update
  rm -rf "$work"
}

install_gcloud() {
  if at_pin gcloud; then
    say "gcloud at its pin: $(gcloud --version | head -1)"
    return
  fi
  have unzip || apt_install unzip
  work="$(mktemp -d)"
  download "https://dl.google.com/dl/cloudsdk/channels/rapid/downloads/google-cloud-cli-${GCLOUD_VERSION}-linux-x86_64.tar.gz" \
    "$work/gcloud.tar.gz"
  tar -C "$work" -xzf "$work/gcloud.tar.gz"
  # An install off the pin is replaced, not upgraded in place.
  rm -rf /opt/google-cloud-sdk
  /bin/sh "$work/google-cloud-sdk/install.sh" --quiet --install-dir=/opt/google-cloud-sdk \
    --usage-reporting=false --path-update=false --command-completion=false
  for tool in gcloud gsutil bq; do
    [ -e "/opt/google-cloud-sdk/bin/$tool" ] && ln -sf "/opt/google-cloud-sdk/bin/$tool" "/usr/local/bin/$tool"
  done
  rm -rf "$work"
}

install_windows() {
  [ -e /dev/kvm ] || die "windows: no /dev/kvm; enable virtualisation in the firmware and in the kernel"
  have incus || die "windows: Incus is the VM host here; install incus first"
  if [ -z "$windows_iso" ]; then
    say "windows: KVM and Incus are present. The DSC node is a Windows Server VM from an"
    say "windows: evaluation image you supply with --windows-iso FILE; it is licensed, so it"
    say "windows: is never downloaded here. This script does not create the VM."
    return
  fi
  [ -f "$windows_iso" ] || die "windows: no such image: $windows_iso"
  say "windows: image present at $windows_iso. This script does not create the VM."
}

# --- checks -----------------------------------------------------------------

# probe NAME COMMAND... — prints one line; fails when the command does not
# run, or when a pinned component reports another version.
probe() {
  name="$1"
  shift
  if ! out="$("$@" 2>&1)"; then
    printf 'MISS   %-12s wanted %s\n' "$name" "$(wanted "$name")"
    return 1
  fi
  first="$(printf '%s' "$out" | head -1 | cut -c1-100)"
  if pinned "$name"; then
    if ! at_pin "$name"; then
      printf 'OLD    %-12s has %s, wanted %s\n' "$name" "$first" "$(wanted "$name")"
      return 1
    fi
  fi
  printf 'ok     %-12s %s\n' "$name" "$first"
  return 0
}

check_component() {
  case "$1" in
    docker) probe docker docker --version ;;
    podman) probe podman podman --version ;;
    kind) probe kind kind version ;;
    k3d) probe k3d k3d version ;;
    kwok)
      # Both binaries ship in the same release and each is reported on its own,
      # because one at the pin beside one off it reads as installed otherwise.
      # Both rows run before the answer, so a failed one cannot hide the other.
      kwok_rows=0
      probe kwokctl kwokctl --version || kwok_rows=1
      probe kwok kwok --version || kwok_rows=1
      return "$kwok_rows"
      ;;
    incus) probe incus incus --version ;;
    terraform) probe terraform terraform version ;;
    tofu) probe tofu tofu version ;;
    pulumi) probe pulumi pulumi version ;;
    packer) probe packer packer version ;;
    localstack) probe localstack docker image inspect "localstack/localstack:$LOCALSTACK_VERSION" ;;
    az) probe az az --version ;;
    aws) probe aws aws --version ;;
    gcloud) probe gcloud gcloud --version ;;
    windows)
      if [ -e /dev/kvm ] && have incus; then
        printf 'ok     %-12s %s\n' windows "KVM and Incus present; the VM is created by hand from the evaluation image"
        return 0
      fi
      printf 'MISS   %-12s %s\n' windows "KVM and Incus are both needed"
      return 1
      ;;
  esac
}

# --- argument handling ------------------------------------------------------

while [ "$#" -gt 0 ]; do
  case "$1" in
    --check) mode="check" ;;
    --dry-run) mode="dry-run" ;;
    --only)
      [ -n "${2:-}" ] || die "--only needs a comma-separated list of components"
      only="$2"
      shift
      ;;
    --skip)
      [ -n "${2:-}" ] || die "--skip needs a comma-separated list of components"
      skip="$2"
      shift
      ;;
    --windows-iso)
      [ -n "${2:-}" ] || die "--windows-iso needs a path"
      windows_iso="$2"
      shift
      ;;
    -h | --help) usage && exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
  shift
done

# A name that is not a component is refused, so a typo does not select nothing.
for name in ${only//,/ } ${skip//,/ }; do
  case " $COMPONENTS " in
    *" $name "*) ;;
    *) die "unknown component: $name (components: $COMPONENTS)" ;;
  esac
done

selected() {
  if [ -n "$only" ]; then
    case ",$only," in *",$1,"*) ;; *) return 1 ;; esac
  fi
  if [ -n "$skip" ]; then
    case ",$skip," in *",$1,"*) return 1 ;; esac
  fi
  return 0
}

if [ "$mode" = "check" ]; then
  missing=0
  for component in $COMPONENTS; do
    selected "$component" || continue
    check_component "$component" || missing=$((missing + 1))
  done
  if [ "$missing" -gt 0 ]; then
    say ""
    say "$missing component(s) missing or off their pin on this host; run tools/lab/setup-runner.sh as root"
    exit 1
  fi
  say ""
  say "every selected component is present and at its pin"
  exit 0
fi

if [ "$mode" = "install" ]; then
  [ "$(id -u)" -eq 0 ] || die "installing needs root: sudo $0 $args"
  if [ -r /etc/os-release ]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    [ "${ID:-}" = "ubuntu" ] || die "this script is written for Ubuntu 24.04, not ${ID:-an unknown distribution}"
    case "${VERSION_ID:-}" in
      24.04*) ;;
      *) say "warning: written for Ubuntu 24.04, this host is ${VERSION_ID:-unknown}" ;;
    esac
  fi
  have curl || apt_install curl
fi

for component in $COMPONENTS; do
  selected "$component" || continue
  if [ "$mode" = "dry-run" ]; then
    printf 'would  %-12s %-28s from %s\n' "$component" "$(wanted "$component")" "$(source_of "$component")"
    continue
  fi
  say "==> $component"
  "install_$component"
done

if [ "$mode" = "install" ]; then
  say ""
  say "now run: tools/lab/setup-runner.sh --check"
fi
