#!/bin/bash
set -euo pipefail

rid=z2K8fticzSEZb5PF9YDFk2GHY3V3b
delegate=z6MkkqggdCL9gzKmDcrEYVjT4NW5TbB8E6jmkrnW34sj9oih
key=MCowBQYDK2VwAyEAXuTCGhW0llFE1Mc4o1AM+Hi7NG7XFqrWxou2vnM0Z8o=
identity=d46a0e37432b76d7589eca41e84a4f349a6ab68d
floor=db2be06c271ad0ac34a8b0516d107f023cd7da4c
stable_base=23376d0b1deb0dfa6a8473d3ac7fa60f442c3153
seeds=(
  iris.radicle.network seed.radicle.garden seed.pipapo.org radicle.jarg.io
  radicle.jobby.work seed.mandos.site seed.clem.gleeze.com
)
export GIT_TERMINAL_PROMPT=0 GIT_NO_REPLACE_OBJECTS=1
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_COMMON_DIR GIT_NAMESPACE

stop() {
  printf '%s\n' "$1" >&2
  exit "${2:-12}"
}

step() {
  printf '\n==> %s\n' "$1"
}

progress() {
  if [[ $mode == --update && $report == --progress ]]; then
    printf '::pengvin::%s\n' "$*"
  fi
}

require_build_tools() {
  if ! command -v cc >/dev/null; then
    local id
    for id in $(. /etc/os-release && echo "${ID:-} ${ID_LIKE:-}"); do
      case $id in
        arch | cachyos | manjaro | endeavouros) stop "Install GCC first: sudo pacman -S --needed gcc" ;;
        fedora | nobara | rhel | centos) stop "Install GCC first: sudo dnf install gcc" ;;
        debian | ubuntu | linuxmint | pop) stop "Install GCC first: sudo apt install gcc" ;;
      esac
    done
    stop "Install a C compiler first."
  fi
  if ! command -v glslangValidator >/dev/null; then
    local id
    for id in $(. /etc/os-release && echo "${ID:-} ${ID_LIKE:-}"); do
      case $id in
        arch | cachyos | manjaro | endeavouros) stop "Install glslang: sudo pacman -S --needed glslang" ;;
        fedora | nobara | rhel | centos) stop "Install glslang: sudo dnf install glslang" ;;
        debian | ubuntu | linuxmint | pop) stop "Install glslang: sudo apt install glslang-tools" ;;
      esac
    done
    stop "Install glslangValidator to compile the shaders."
  fi
  if ! command -v rustup >/dev/null || ! command -v cargo >/dev/null; then
    stop "Install Rustup first: https://rustup.rs"
  fi
}

fetch_https() {
  local repo=$1 url=$2 limit=$3
  shift 3
  timeout --foreground -k 3 "$limit" git -C "$repo" -c fetch.fsckObjects=true -c http.lowSpeedLimit=1024 \
    -c http.lowSpeedTime=10 fetch -q --no-tags --no-write-fetch-head --no-recurse-submodules --no-auto-maintenance \
    "$url" "$@" 2>/dev/null
}

signed_ref() {
  local oid name
  while read -r oid name; do
    if [[ $name == "$2" && $oid =~ ^[a-f0-9]{40}$ ]]; then
      echo "$oid"
      return
    fi
  done <"$1"
  return 1
}

verify_refs() {
  local tip=refs/seeds/$1 file=$tmp/$1
  git -C "$tmp/git" cat-file blob "$tip:refs" >"$file" &&
    git -C "$tmp/git" cat-file blob "$tip:signature" >"$file.sig" &&
    openssl pkeyutl -verify -rawin -pubin -inkey "$tmp/delegate.pem" -sigfile "$file.sig" -in "$file" >/dev/null &&
    [[ $(signed_ref "$file" refs/rad/root) == "$identity" ]] &&
    signed_ref "$file" refs/rad/sigrefs-parent
}

repository() {
  [[ $(git -C "$1" rev-parse --is-inside-work-tree --show-prefix 2>/dev/null) == true ]]
}

sound() {
  local depth=--connectivity-only
  [[ $mode == --check ]] || depth=--full
  repository "$src" && git -C "$src" fsck "$depth" --no-dangling --no-progress >/dev/null 2>&1
}

sync_release() {
  local host parent newest='' kept i
  local jobs=() verified=()
  [[ $(openssl version 2>/dev/null) =~ ^OpenSSL\ ([0-9]+) && ${BASH_REMATCH[1]} -ge 3 ]] || stop "Install OpenSSL 3 first."
  tmp=$(mktemp -d "$data/release.XXXXXXXX")
  trap "$(printf 'rm -rf -- %q' "$tmp")" EXIT
  printf '%s\n' '-----BEGIN PUBLIC KEY-----' "$key" '-----END PUBLIC KEY-----' >"$tmp/delegate.pem"
  progress sync
  git init -q --bare "$tmp/git"
  for host in "${seeds[@]}"; do
    fetch_https "$tmp/git" "https://$host/$rid.git" 15 "+refs/namespaces/$delegate/refs/rad/sigrefs:refs/seeds/$host" &
    jobs+=($!)
  done
  for i in "${!seeds[@]}"; do
    host=${seeds[i]}
    wait "${jobs[i]}" || continue
    parent=$(verify_refs "$host" 2>/dev/null) || continue
    git -C "$tmp/git" merge-base --is-ancestor "$floor" "$parent" 2>/dev/null || continue
    verified+=("$host")
    if [[ $parent == "$newest" ]]; then
      cmp -s "$tmp/$host" "$signed" || stop "The seeds serve conflicting signed releases." 20
    elif [[ -z $newest ]] || git -C "$tmp/git" merge-base --is-ancestor "$newest" "$parent"; then
      newest=$parent
      signed=$tmp/$host
    elif ! git -C "$tmp/git" merge-base --is-ancestor "$parent" "$newest"; then
      stop "The seeds serve conflicting signed releases." 20
    fi
  done
  [[ -n $newest ]] || stop "No mirror returned a recent signed release. Try again later." 20
  release=$(signed_ref "$signed" "refs/heads/$branch") || stop "The $branch branch is unavailable on Radicle." 20
  for host in "${verified[@]}"; do
    if [[ $(signed_ref "$tmp/$host" "refs/heads/$branch") == "$release" ]]; then
      sources+=("https://$host/$rid.git")
    fi
  done
  [[ $mode != --check ]] || return 0
  if [[ -e $src || -L $src ]] && ! sound; then
    kept=$src.$(date +%Y%m%d-%H%M%S)
    mv -T "$src" "$kept" || stop "Cannot move $src out of the way." 30
    printf 'Downloading the source again, because the copy on disk is damaged. The old one is in %s\n' "$kept" >&2
  fi
  if [[ ! -e $src ]]; then
    git init -q "$src" || stop "Cannot create $src" 30
  fi
}

fetch_commit() {
  git -C "$src" cat-file -e "$1^{commit}" 2>/dev/null && return 0
  local count=${#sources[@]} start i source
  start=$((RANDOM % count))
  for ((i = 0; i < count; i++)); do
    source=${sources[(start + i) % count]}
    [[ $mode != install ]] || step "Downloading PengVIn from ${source%/*}"
    fetch_https "$src" "$source" 600 "$1" &&
      git -C "$src" cat-file -e "$1^{commit}" 2>/dev/null && return 0
  done
  stop "Could not fetch the signed source." 20
}

fetch_source() {
  local target=${restore:-$release}
  progress verify "${target:0:12}"
  fetch_commit "$release"
  if [[ $branch == main ]]; then
    git -C "$src" merge-base --is-ancestor "$stable_base" "$release" 2>/dev/null || stop "The stable mirrors are out of date. Try again later." 20
  fi
  local head previous other
  previous=$(git -C "$src" rev-parse --verify -q "refs/pengvin/$branch") || previous=
  if [[ -n $previous ]]; then
    git -C "$src" merge-base --is-ancestor "$previous" "$release" || stop "The release would roll back or replace your $branch history." 30
  fi
  head=$(installed_commit) || return 0
  if [[ $head == "$previous" ]] || git -C "$src" merge-base --is-ancestor "$head" "$release"; then
    return
  fi
  if [[ $branch == unstable ]]; then
    if ! other=$(git -C "$src" rev-parse --verify -q refs/pengvin/main); then
      other=$(signed_ref "$signed" refs/heads/main) || stop "The main branch is unavailable on Radicle." 20
      fetch_commit "$other"
      git -C "$src" merge-base --is-ancestor "$head" "$other" || stop "The installed build is not in the stable history." 30
      other=$head
    fi
  else
    other=$(git -C "$src" rev-parse --verify -q refs/pengvin/unstable) || other=
  fi
  if [[ $head != "$other" ]]; then
    local restored
    restored=$(git -C "$src" rev-parse --verify -q refs/pengvin/restored) || restored=
    [[ $head == "$restored" && -n $other ]] && git -C "$src" merge-base --is-ancestor "$head" "$other" ||
      stop "The release does not follow the installed build." 30
  fi
  git -C "$src" merge-base "$head" "$release" >/dev/null || stop "The channels have no shared history." 30
}

save_revision() {
  local action="delete refs/pengvin/restored"
  if [[ -n $restore ]]; then action="update refs/pengvin/restored $restore"; fi
  git -C "$src" update-ref --stdin <<EOF || stop "Cannot save the $branch revision." 30
update refs/pengvin/$branch $tip
$action
EOF
}

check_out() {
  repository "$build" && git -C "$build" checkout -q -f --detach "$release" 2>/dev/null &&
    git -C "$build" clean -qfdx
}

# Kerosene ships beside PengVIn, switched off. It needs a C++ compiler, which PengVIn itself
# does not: without one, or when Kerosene does not build, the install goes on without it.
build_kerosene() {
  local cxx=${CXX:-c++}
  if ! command -v "${cxx%% *}" >/dev/null; then
    printf 'No C++ compiler found, so Kerosene is not installed.\n' >&2
    return 1
  fi
  step "Building Kerosene"
  (cd "$build" && CARGO_TARGET_DIR=$data/target cargo build --release --locked -p kerosene) && return
  printf 'Kerosene did not build, so it is not installed.\n' >&2
  return 1
}

build_release() {
  if ! check_out; then
    rm -rf "$build"
    git clone -q --shared --no-checkout "$src" "$build" && check_out || stop "Cannot check out the signed source." 30
  fi
  require_build_tools
  save_revision
  progress build
  step "Building PengVIn"
  (cd "$build" && CARGO_TARGET_DIR=$data/target cargo build --release --locked -p pengvin) || stop "Build failed." 40
  "$data/target/release/pengvin" --version >/dev/null || stop "The new build does not start." 40
  local kerosene=()
  if build_kerosene; then
    kerosene=(--kerosene "$build/mods/kerosene")
  fi
  progress install
  "$data/target/release/pengvin" install ${kerosene[@]+"${kerosene[@]}"} || stop "Installation failed." 40
}

installed_commit() {
  local current
  current=$(readlink -f "$data/current") || return 1
  current=${current##*/}
  current=${current%%-*}
  [[ $current =~ ^[a-f0-9]{12}$ ]] && git -C "$src" rev-parse --verify -q "$current^{commit}"
}

# The installed build keeps the channel that put it there, with its commit, so the launcher knows which one it is on.
# Only how it looks depends on this, so a failure to write it leaves the update installed.
record_channel() {
  local folder
  folder=$(readlink -f "$data/current") || return 0
  printf '%s %s\n' "$branch" "$release" >"$folder/.channel" && mv -f "$folder/.channel" "$folder/channel" || :
}

installed() {
  local current
  current=$(readlink -f "$data/current") || return 1
  [[ -x $pengvin && ${current##*/} == "${release:0:12}-"* ]]
}

main() {
  [[ $(uname -sm) == 'Linux x86_64' ]] || stop "PengVIn runs on x86-64 Linux, and this is $(uname -sm)"
  [[ $(id -u) != 0 ]] || stop "Run this as your own user, not as root."
  local data=${XDG_DATA_HOME:-}
  [[ $data == /* ]] || data=$HOME/.local/share
  data=$data/PengVIn
  local src=$data/src build=$data/build pengvin=$data/current/pengvin mode=${1:-install} report= tool release
  local branch=main option tip stable restore= history=false known=false tmp signed
  local sources=()
  for option in "${@:2}"; do
    case $option in
      --unstable) branch=unstable ;;
      --progress) report=--progress ;;
      --history) [[ $mode == --check ]] || stop "History requires an update check."; history=true ;;
      --restore=*)
        restore=${option#*=}
        [[ $mode == --update && $restore =~ ^[a-f0-9]{40}$ ]] || stop "Invalid build ID." 30
        ;;
      *) stop "Unknown update option: $option" ;;
    esac
  done
  for tool in timeout flock sha256sum; do
    command -v "$tool" >/dev/null || stop "Install $tool first."
  done
  mkdir -p "$data"
  if [[ $mode != --check ]]; then
    exec 9>>"$data/update.lock"
    flock -n 9 || stop "Another update is running." 14
    if [[ -d $src/target && ! -L $src/target && ! -e $data/target ]]; then
      mv -T "$src/target" "$data/target" 2>/dev/null || :
    fi
  fi
  PATH=${CARGO_HOME:-$HOME/.cargo}/bin:$PATH
  command -v git >/dev/null || stop "Install git first."
  [[ $mode != install ]] || step "Looking for the latest signed release"
  sync_release
  if [[ $mode == --check ]]; then
    if sound; then
      known=true
      fetch_source
    fi
    echo "$release"
    if [[ $history == true && $known == true ]]; then
      git -C "$src" log --first-parent --skip=1 --no-show-signature --format='%H%x09%cs%x09%s' "$release" -- ||
        stop "Cannot read the $branch history." 30
    fi
    return
  fi
  fetch_source
  tip=$release
  if [[ -n $restore ]]; then
    git -C "$src" rev-list --first-parent --skip=1 "$tip" -- | grep -Fx "$restore" >/dev/null ||
      stop "That build is not in the $branch history." 30
    release=$restore
  fi
  if [[ $branch == unstable ]] && ! git -C "$src" show-ref --verify --quiet refs/pengvin/main && stable=$(installed_commit); then
    git -C "$src" update-ref refs/pengvin/main "$stable" || stop "Cannot save the stable revision." 30
  fi
  if installed; then
    save_revision
  else
    build_release
    progress confirm
    installed || stop "The installed version does not match the signed release." 40
  fi
  record_channel
  [[ $mode == install ]] || return 0
  exec 9>&-
  if [[ -n ${WAYLAND_DISPLAY:-}${DISPLAY:-} ]]; then
    setsid -f "$pengvin" gui </dev/null >/dev/null 2>&1
    step "PengVIn is open, and it is in your application menu from now on"
  else
    step "PengVIn is in your application menu"
  fi
}

main "$@"
