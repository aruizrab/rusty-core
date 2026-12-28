#!/bin/sh
# Installs a released Rusty Core for the user who runs this, without root and without questions.
# docs/install.md says what it does and what it checks. For any POSIX shell.
{ # A shell runs this only once it has read the last line, so half a download does nothing.
set -eu
export LC_ALL=C
unset CDPATH

repo=aruizrab/rusty-core
guide=https://github.com/$repo/blob/main/docs/install.md
script="curl -fsSL https://raw.githubusercontent.com/$repo/main/install.sh | sh"

usage() {
  cat <<END
Installs Rusty Core in ~/.local, for Linux on x86-64 and ARM64.

  $script

With options: | sh -s -- <option>...
  --version <version>  Install this one, such as v0.3.0, and not the newest
  --verify             Stop if the signature cannot be checked. That needs the
                       GitHub CLI (gh), signed in
  --no-verify          Do not check the signature, even if gh is there
  --no-path            Do not change the startup file of the shell
  --uninstall          Remove what this script installed
  --help               Print this
END
}

say() { printf '%s\n' "$*"; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }

# shellcheck disable=SC2317,SC2329 # The trap calls it.
finish() {
  status=$?
  trap - EXIT
  rm -rf "$work"
  # It can end right after the switch to the new version, which then has to stay.
  [ -z "$new" ] || [ "$(readlink "$base/current" || true)" = "${new##*/}" ] || rm -rf "$new" "$new.link"
  exit "$status"
}

fetch() { # url, file
  if has curl; then
    curl --proto '=https' --fail --silent --show-error --location --retry 3 --connect-timeout 20 \
      --speed-limit 100 --speed-time 60 --output "$2" "$1"
  else
    wget -q -T 60 -O "$2" "$1"
  fi
}

find_target() {
  case $(uname -s) in
    Linux) ;;
    Darwin) fail "there is no program for macOS yet. $guide#other-systems says what works there" ;;
    MINGW* | MSYS* | CYGWIN*)
      fail "there is no program for Windows yet. Use a Linux distribution in WSL. More: $guide#other-systems" ;;
    *) fail "there is no program for $(uname -s). More: $guide#other-systems" ;;
  esac
  case $(uname -m) in
    x86_64 | amd64) target=x86_64-unknown-linux-musl ;;
    aarch64 | arm64) target=aarch64-unknown-linux-musl ;;
    *) fail "there are programs for x86-64 and ARM64, but not for $(uname -m). More: $guide#other-systems" ;;
  esac
}

# Whether the link was made by this script.
is_ours() { [ -L "$link" ] && [ "$(readlink "$link")" = "$base/current/rusty-core" ]; }

# Downloads the archive and sets tag and archive.
download() {
  if [ -n "$tag" ]; then from=download/$tag; else from=latest/download; fi
  url=https://github.com/$repo/releases/$from/SHA256SUMS
  fetch "$url" "$work/SHA256SUMS" ||
    fail "could not download $url. Is there a network, and is ${tag:-a release} on https://github.com/$repo/releases?"
  found=$(sed -nE "s/^([0-9a-f]{64})  rusty-core-(v[0-9][0-9A-Za-z.-]*)-$target\.tar\.gz\$/\1 \2/p" "$work/SHA256SUMS")
  sum=${found%% *}
  if [ -z "$found" ] || [ "$found" != "$sum ${tag:-${found#* }}" ]; then
    fail "$url does not list one program for $target"
  fi
  tag=${found#* }

  name=rusty-core-$tag-$target.tar.gz
  archive=$work/$name
  say "Downloading $name"
  fetch "https://github.com/$repo/releases/download/$tag/$name" "$archive" || fail "could not download $name"
  [ "$(sha256sum <"$archive" | cut -d ' ' -f 1)" = "$sum" ] || fail "$name is damaged: its checksum is wrong. Try again"
}

# Says why the signature cannot be checked here, or nothing.
why_unverifiable() {
  if ! has gh; then
    echo "the GitHub CLI (gh) is not installed"
  elif ! gh attestation verify --help 2>/dev/null | grep -q -e --source-ref; then
    echo "this version of the GitHub CLI (gh) is too old"
  elif ! gh auth token --hostname github.com >/dev/null 2>&1; then
    echo "the GitHub CLI (gh) is not signed in"
  fi
}

check_signature() {
  if [ "$verify" = no ]; then
    unverified="you asked for that"
    return
  fi
  unverified=$(why_unverifiable)
  if [ -n "$unverified" ]; then
    [ "$verify" = auto ] || fail "could not check the signature: $unverified"
    return
  fi
  ref=refs/heads/main
  [ "$tag" != v0.2.0 ] || ref=refs/tags/v0.2.0 # It was signed for its tag, unlike later ones.
  gh attestation verify "$archive" --hostname github.com --repo "$repo" --source-ref "$ref" \
    --signer-workflow "$repo/.github/workflows/release.yml" >/dev/null ||
    fail "gh could not confirm that $repo built this file, so nothing was installed. If only the check does not work here, --no-verify leaves it out"
}

# Unpacks into a new directory, and switches to it in one step.
unpack() {
  mkdir -p "$base" "$bin"
  new=$(mktemp -d "$base/$tag.XXXXXX")
  # Both files have the name of the directory in theirs, so that no copy of it counts as ours.
  unfinished=$new/.${new##*/}.unfinished
  : >"$unfinished"
  tar -xzof "$archive" -C "$new" --strip-components 1 || fail "could not unpack $name. That needs tar, gzip and 60 MB in $base"
  # An old release under a new name has a valid signature too.
  version=$("$new/rusty-core" --version) || fail "$name does not run on this machine, or $base does not allow programs"
  case $version in
    "rusty-core ${tag#v}+"*) ;;
    *) fail "$name holds another version: $version" ;;
  esac
  (cd "$new" && find . -type f ! -name "${unfinished##*/}" -exec sha256sum {} +) >"$work/files"
  cp "$work/files" "$new/.${new##*/}.installed"
  rm "$unfinished"
  chmod 755 "$new"

  old=$(readlink "$base/current" || true)
  ln -s "${new##*/}" "$new.link"
  mv -fT "$new.link" "$base/current" || fail "could not replace $base/current"
  new=''
  is_ours || ln -s "$base/current/rusty-core" "$link"
  case $old in
    */*) ;;
    v*.??????) remove_version "$base/$old" ;;
  esac
  # What interrupted runs left. Another run that is under way has a newer one.
  find "$base" -maxdepth 1 -name 'v*.??????' -mmin +60 >"$work/left"
  while IFS= read -r directory; do remove_version "$directory" >/dev/null; done <"$work/left"
}

# Removes the files of a version that are as they were installed, and nothing that this script did not make.
remove_version() { # directory
  [ -d "$1" ] || return 0
  list=.${1##*/}.installed
  if [ -e "$1/.${1##*/}.unfinished" ]; then # Nobody used it.
    rm -rf "$1"
    return
  elif [ ! -e "$1/$list" ]; then
    say "Kept $1, because it is not from this script"
    return
  fi
  (
    cd "$1" || exit
    find . -type f >"$work/here" # Not what a link of the user leads to.
    sha256sum -c "$list" 2>/dev/null | sed -n 's/: OK$//p' | grep -xF -f "$work/here" >"$work/unchanged" || true
    while IFS= read -r file; do rm -f "$file"; done <"$work/unchanged"
    [ -n "$(find . ! -type d ! -path "./$list")" ] || rm -f "$list"
    find . -depth -type d ! -path . -exec rmdir {} \; 2>/dev/null || true
  )
  rmdir "$1" 2>/dev/null || say "Kept what you added or changed in $1"
}

# The $HOME is for the shell that reads this later.
# shellcheck disable=SC2016
set_lines() {
  mark='# Added by the installer of rusty-core'
  line='export PATH="$PATH:$HOME/.local/bin" '$mark
  fish_line='set -gx PATH $PATH $HOME/.local/bin '$mark
  made=', which made this file'
}

# Finds the lines of this script.
grep_lines() { # option, file
  grep "$1" -xF -e "$line" -e "$line$made" -e "$fish_line" -e "$fish_line$made" "$2"
}

startup_files() {
  printf '%s\n' "$HOME/.bashrc" "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile" \
    "${ZDOTDIR:-$HOME}/.zshrc" "${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/rusty-core.fish"
}

add_to_path() {
  case :$PATH: in *":$bin:"*) return ;; esac
  say
  add=$line shell=${SHELL:-}
  case ${shell##*/} in
    bash)
      # A login shell, as over SSH, reads only the first of these. Mostly, that reads .bashrc too.
      for file in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do [ ! -e "$file" ] || break; done
      if ! grep -qs bashrc "$file"; then add_line; fi
      file=$HOME/.bashrc
      ;;
    zsh) file=${ZDOTDIR:-$HOME}/.zshrc ;;
    fish) file=${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/rusty-core.fish add=$fish_line ;;
    *) file=$HOME/.profile ;;
  esac
  add_line
  say "For this terminal:"
  say "  ${add% "$mark"}"
}

add_line() { # Adds the line to the file, or says why not.
  if [ "$path" = no ]; then
    say "$bin is not in your PATH. The line below in $file would add it."
  elif [ -e "$file" ] && grep_lines -q "$file"; then
    say "$file already adds $bin to your PATH, for new terminals."
  elif mkdir -p "${file%/*}" 2>/dev/null && append 2>/dev/null; then
    say "Added $bin to your PATH, for new terminals, with a line at the end of $file."
  else
    say "Could not change $file. Add the line below to it, because $bin is not in your PATH."
  fi
}

append() {
  if [ ! -e "$file" ]; then
    printf '%s\n' "$add$made" >"$file"
    return
  fi
  [ ! -s "$file" ] || [ -z "$(tail -c 1 "$file")" ] || echo >>"$file" || return
  printf '%s\n' "$add" >>"$file"
}

remove_from_path() {
  startup_files >"$work/startup"
  while IFS= read -r file; do
    if [ ! -f "$file" ] || ! grep_lines -q "$file"; then continue; fi
    if [ -n "$(ls -A "$bin/" 2>/dev/null)" ]; then
      say "Kept the line in $file that adds $bin to your PATH, because other programs are there"
      continue
    fi
    empty=keep
    ! grep -qF "$mark$made" "$file" || empty=remove
    real=$(readlink -f "$file") # So that a link stays one.
    if next=$(mktemp "$real.XXXXXX" 2>/dev/null) && cp -p "$real" "$next" &&
      { grep_lines -v "$real" >"$next" || [ $? = 1 ]; }; then
      if [ -s "$next" ] || [ $empty = keep ]; then mv -f "$next" "$real"; else rm -f "$next" "$real"; fi
      say "Removed the line from $file that added $bin to your PATH"
    else
      [ -z "$next" ] || rm -f "$next"
      say "Could not change $file. Remove its line with: $mark"
    fi
  done <"$work/startup"
}

install() {
  has curl || has wget || fail "this needs curl or wget"
  for command in tar gzip sha256sum mktemp readlink; do has "$command" || fail "this needs $command"; done
  find_target
  if [ -e "$link" ] || [ -L "$link" ]; then
    is_ours || fail "$link is there already, and not from this script. Move it away first"
  fi
  if [ -e "$base/current" ] && [ ! -L "$base/current" ]; then
    fail "$base/current is there already, and not from this script. Move it away first"
  fi
  download
  check_signature
  unpack

  say "Installed $version in $base"
  if [ -z "$unverified" ]; then
    say "Its signature is valid: the release workflow of $repo built it."
  else
    say "Its checksum is right, but its signature was not checked, because $unverified."
    say "So this does not show who made it. More: $guide#what-is-checked"
  fi
  [ -z "${SUDO_USER:-}" ] || say "This works for $(id -un) only. To install it for $SUDO_USER, run this without sudo."
  add_to_path
  other=$(command -v rusty-core || true)
  if [ -n "$other" ] && [ "$other" != "$link" ]; then
    say
    say "Note that rusty-core still starts $other, which comes first in your PATH."
  fi
  say
  say "Try it:"
  # shellcheck disable=SC2088 # For people to copy.
  say "  rusty-core sim ~/.local/share/rusty-core/current/scenarios/one-ping.yaml runs/first"
  say "Remove it:"
  say "  $script -s -- --uninstall"
}

uninstall() {
  found=no
  if is_ours; then
    rm -f "$link"
    found=yes
  fi
  rmdir "$bin" 2>/dev/null || true
  remove_from_path
  if [ -L "$base/current" ]; then
    rm -f "$base/current"
    found=yes
  fi
  for directory in "$base"/v*.??????; do remove_version "$directory"; done
  rmdir "$base" 2>/dev/null || true
  if [ "$found" = yes ]; then say "Removed rusty-core"; else say "rusty-core was not installed by this script"; fi
}

main() {
  tag='' verify=auto path=yes action=install
  while [ $# -gt 0 ]; do
    case $1 in
      --version)
        [ $# -gt 1 ] || fail "--version needs a version, such as v0.3.0"
        shift
        tag=v${1#v}
        case $tag in v[0-9]*) ;; *) fail "'$1' is not a version, such as v0.3.0" ;; esac
        case $tag in *[!0-9A-Za-z.-]*) fail "'$1' is not a version, such as v0.3.0" ;; esac
        ;;
      --verify) verify=yes ;;
      --no-verify) verify=no ;;
      --no-path) path=no ;;
      --uninstall) action=uninstall ;;
      --help) usage; return ;;
      *) usage >&2; fail "unknown option '$1'" ;;
    esac
    shift
  done
  case ${HOME:-} in
    /*) [ -d "$HOME" ] || fail "your home directory $HOME does not exist" ;;
    *) fail "HOME is not set to your home directory" ;;
  esac
  base=$HOME/.local/share/rusty-core
  bin=$HOME/.local/bin
  link=$bin/rusty-core
  set_lines
  new=''
  work=$(mktemp -d)
  trap finish EXIT
  trap 'echo interrupted >&2; exit 130' HUP INT TERM
  case $action in
    install) install ;;
    uninstall) uninstall ;;
  esac
}

main "$@"
exit
}
