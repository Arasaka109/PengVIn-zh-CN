#!/bin/bash
set -euo pipefail

rid=z2K8fticzSEZb5PF9YDFk2GHY3V3b
delegate=z6MkkqggdCL9gzKmDcrEYVjT4NW5TbB8E6jmkrnW34sj9oih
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

fetch_release() {
  local seeds=(
    z6MkmXdBVkNiieUuEAgS6Td4qMzqP969tFfTpe3Lx79iS2Wf@seed.pipapo.org:8776
    z6MkwfrBy9mKTfcVELcV4wc6zfN379FPMnAqsxnwt4j2TdQ2@radicle.jarg.io:8776
    z6MkhjKqmc1DUydGfKmGZfbQVNeyzQpaE8FW1NcFwx8WitBz@radicle.jobby.work:8776
    z6MkuMHNamtDv1RHB4852iq4DZVr9ysWCQyC5zNEaywERwDq@37.156.44.41:8443
  )
  local count=${#seeds[@]} retries limit=12 deadline=$((SECONDS + 90))
  local start=$((RANDOM % count)) peer output status
  local preferred=()
  for ((retries = 0; retries <= limit && SECONDS < deadline; retries++)); do
    if (( retries > 0 )); then
      progress waiting "$retries" "$limit"
      if (( retries <= count )); then
        peer=${seeds[(start + retries - 1) % count]}
        printf 'Trying PengVIn seed %s…\n' "${peer#*@}" >&2
        if ! timeout --foreground -k 1 6 rad node connect --timeout 4s "$peer" >/dev/null 2>&1; then
          continue
        fi
        preferred=(--seed "${peer%@*}")
      else
        preferred=()
        timeout --foreground -k 1 5 rad node events 2>/dev/null | grep -Fm1 "rad:$rid" >/dev/null || :
      fi
    fi
    progress "$1"
    if output=$(timeout --foreground -k 3 40 rad "$@" "${preferred[@]}" 2>&1); then
      return 0
    else
      status=$?
    fi
    case $status:$output in
      124:* | *'no candidate seeds'* | *'no seeds found'* | *'Target not met'*) ;;
      *) stop "${output:-Could not fetch PengVIn from Radicle.}" 20 ;;
    esac
  done
  stop "No PengVIn seed is reachable. Check your connections with 'rad node status' and try again." 20
}

sync_release() {
  command -v rad >/dev/null || stop "Install Radicle to get PengVIn updates."
  rad node status --only nid >/dev/null 2>&1 || stop "Start Radicle with 'rad node start'."
  local fresh=false
  if [[ $mode != --check && ! -e $src ]]; then
    fetch_release clone --timeout 30s --signed-refs-feature-level parent "rad:$rid" "$src"
    fresh=true
  fi
  if [[ $fresh == false || $mode != install || -e $data/current ]]; then
    fetch_release sync --fetch --replicas 1 --timeout 30s --signed-refs-feature-level parent "rad:$rid"
  fi
  release=$(revision "$remote" "$branch")
}

revision() {
  local ref commit
  ref=$(git ls-remote --exit-code "$1" "refs/heads/$2") || stop "The $2 branch is unavailable on Radicle." 20
  commit=${ref%%[[:space:]]*}
  [[ $commit =~ ^[a-f0-9]{40}$ && $ref == "$commit"$'\t'"refs/heads/$2" ]] || stop "Invalid Radicle revision." 20
  echo "$commit"
}

fetch_commit() {
  if ! git -C "$src" cat-file -e "$2^{commit}" 2>/dev/null; then
    git -C "$src" -c fetch.fsckObjects=true fetch -q --no-tags --no-write-fetch-head --no-recurse-submodules \
      "$1" "$2" || stop "Could not read the signed source from Radicle." 20
  fi
}

fetch_source() {
  progress verify "${release:0:12}"
  fetch_commit "$remote" "$release"
  local head previous other
  head=$(git -C "$src" rev-parse --verify -q HEAD) || return 0
  previous=$(git -C "$src" rev-parse --verify -q "refs/pengvin/$branch") || previous=
  if [[ -n $previous ]]; then
    git -C "$src" merge-base --is-ancestor "$previous" "$release" || stop "The release would roll back or replace your $branch history." 30
  fi
  if [[ $head == "$previous" ]] || git -C "$src" merge-base --is-ancestor "$head" "$release"; then
    return
  fi
  if [[ $branch == unstable ]]; then
    if ! other=$(git -C "$src" rev-parse --verify -q refs/pengvin/main); then
      other=$(revision "rad://$rid" main)
      fetch_commit "rad://$rid" "$other"
      git -C "$src" merge-base --is-ancestor "$head" "$other" || stop "Your checkout has changes outside the stable history." 30
      other=$head
    fi
  else
    other=$(git -C "$src" rev-parse --verify -q refs/pengvin/unstable) || other=
  fi
  [[ $head == "$other" ]] || stop "The release would replace your source history." 30
  git -C "$src" merge-base "$head" "$release" >/dev/null || stop "The channels have no shared history." 30
}

save_revision() {
  git -C "$src" update-ref "refs/pengvin/$branch" "$release" || stop "Cannot save the $branch revision." 30
}

build_release() {
  require_build_tools
  local changes
  changes=$(git -C "$src" status --porcelain --untracked-files=normal) || stop "Cannot inspect $src" 30
  [[ -z $changes ]] || stop "Save your changes in $src before updating." 30
  git -C "$src" checkout -q --no-overwrite-ignore --detach "$release" || stop "Cannot check out the signed source." 30
  save_revision
  progress build
  step "Building PengVIn"
  (cd "$src" && CARGO_TARGET_DIR=$src/target cargo build --release --locked -p pengvin) || stop "Build failed." 40
  progress install
  "$src/target/release/pengvin" install || stop "Installation failed." 40
}

installed() {
  local current
  current=$(readlink -f "$data/current") || return 1
  [[ -x $pengvin && ${current##*/} == "${release:0:12}-"* ]] &&
    [[ $(git -C "$src" rev-parse --verify -q HEAD) == "$release" ]]
}

main() {
  [[ $(uname -sm) == 'Linux x86_64' ]] || stop "PengVIn runs on x86-64 Linux, and this is $(uname -sm)"
  [[ $(id -u) != 0 ]] || stop "Run this as your own user, not as root."
  local data=${XDG_DATA_HOME:-}
  [[ $data == /* ]] || data=$HOME/.local/share
  data=$data/PengVIn
  local src=$data/src pengvin=$data/current/pengvin mode=${1:-install} report= tool release
  local branch=main remote=rad://$rid option
  for option in "${@:2}"; do
    case $option in
      --unstable) branch=unstable; remote=rad://$rid/$delegate ;;
      --progress) report=--progress ;;
      *) stop "Unknown update option: $option" ;;
    esac
  done
  PATH=${RAD_HOME:-$HOME/.radicle}/bin:${CARGO_HOME:-$HOME/.cargo}/bin:$PATH
  for tool in git timeout flock; do
    command -v "$tool" >/dev/null || stop "Install $tool first."
  done
  mkdir -p "$data"
  if [[ $mode != --check ]]; then
    exec 9>>"$data/update.lock"
    flock -n 9 || stop "Another update is running." 14
  fi
  sync_release
  if [[ $mode == --check ]]; then
    if [[ -d $src/.git ]]; then fetch_source; fi
    echo "$release"
    return
  fi
  [[ -d $src/.git ]] || stop "Not a Git checkout: $src" 30
  fetch_source
  if [[ $branch == unstable ]] && ! git -C "$src" show-ref --verify --quiet refs/pengvin/main; then
    git -C "$src" update-ref refs/pengvin/main HEAD || stop "Cannot save the stable revision." 30
  fi
  if installed; then
    save_revision
  else
    build_release
    progress confirm
    installed || stop "The installed version does not match the signed release." 40
  fi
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
