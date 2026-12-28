#!/usr/bin/env bash
# Tests for install.sh, with releases that are made here and without a network.
# Usage: scripts/install-tests.sh [<shell>...], such as dash "busybox sh". Without one, sh.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

expect() { # name, expected, actual
  if [[ $2 != "$3" ]]; then
    echo "FAIL $1: expected '$2', got '$3'" >&2
    cat "$work/log" >&2
    exit 1
  fi
  echo "ok   $1"
}

# Everything that the script may use, and nothing else that this machine has.
mkdir "$work/bin" "$work/web" "$work/uname" "$work/interrupted" "$work/killed"
install -m 755 /dev/null "$work/interrupted/mv"
install -m 755 /dev/null "$work/killed/tar"
for tool in awk bash busybox cat chmod cp cut dash find grep gzip id ln ls mkdir mktemp mv readlink rm rmdir sed sh sha256sum tail tar; do
  if found=$(command -v "$tool"); then ln -s "$found" "$work/bin/"; fi
done
cat >"$work/bin/curl" <<END
#!/bin/sh
# Copies a file of a release that was made here. Breaks off where the file "broken" says.
while [ \$# -gt 1 ]; do [ "\$1" != --output ] || out=\$2; shift; done
file=$work/web/\$(echo "\$1" | sed 's,^https://github.com/aruizrab/rusty-core/releases/,,')
[ -e "\$file" ] || exit 22
case \$1 in *"\$(cat $work/broken)") head -c 100 "\$file" >"\$out"; exit 18 ;; esac
cp "\$file" "\$out"
END
cat >"$work/gh" <<END
#!/bin/sh
case "\$*" in
  *--help) echo "\$(cat $work/gh-flags)" ;;
  'auth token'*) [ -e $work/signed-in ] ;;
  *) echo "\$*" >$work/verified; [ -e $work/genuine ] ;;
esac
END
cat >"$work/bin/uname" <<END
#!/bin/sh
cat $work/uname/\$1
END
ln -s "$(command -v head)" "$work/bin/"
chmod +x "$work/bin/curl" "$work/gh" "$work/bin/uname"

release() { # tag, version that the program says
  local name target
  mkdir -p "$work/web/download/$1"
  for target in x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
    name=rusty-core-$1-$target
    mkdir -p "$work/$name/scenarios"
    printf '#!/bin/sh\necho "rusty-core %s+0123456789ab"\n' "${2:-${1#v}}" >"$work/$name/rusty-core"
    chmod +x "$work/$name/rusty-core"
    echo "$1" >"$work/$name/scenarios/one-ping.yaml"
    tar -czf "$work/web/download/$1/$name.tar.gz" -C "$work" "$name"
    rm -r "${work:?}/$name"
  done
  (cd "$work/web/download/$1" && sha256sum -- *.tar.gz >SHA256SUMS)
}
newest() { mkdir -p "$work/web/latest"; ln -sfn "../download/$1" "$work/web/latest/download"; }
release v0.2.0
release v1.0.0
release v1.1.0
release v1.2.0 1.0.0
newest v1.0.0

fresh() { # A new user, on a machine without gh.
  rm -rf "${work:?}/home" "$work/bin/gh" "$work/signed-in" "$work/genuine" "$work/verified"
  home=$work/home/some\ body
  mkdir -p "$home"
  echo nothing >"$work/broken"
  echo --source-ref >"$work/gh-flags"
  echo Linux >"$work/uname/-s"
  echo x86_64 >"$work/uname/-m"
}
installer() { # option...
  # shellcheck disable=SC2086 # The shell can have an argument.
  env -i HOME="$home" PATH="${path:-$work/bin}" SHELL="/bin/${login-bash}" TMPDIR="$work" $shell -s -- "$@" \
    <"${script:-install.sh}" >"$work/log" 2>&1 && echo pass || echo fail
}
installed() { "$home/.local/bin/rusty-core" --version 2>/dev/null || echo nothing; }
left() { (cd "$home" && find . ! -type d | sort | paste -sd ' '); }
says() { if grep -qF -- "$1" "$work/log"; then echo yes; else echo no; fi; }
one='rusty-core 1.0.0+0123456789ab' two='rusty-core 1.1.0+0123456789ab'

for shell in "${@:-sh}"; do
  echo "With $shell"
  fakes=true # The BusyBox of Ubuntu does not start our uname and mv, but its own.
  if $shell -c 'PATH=/nowhere; mv --help' >/dev/null 2>&1; then
    fakes=false
    echo "skip other systems and an interrupted switch, because this shell has its own uname and mv"
  fi
  fresh
  printf 'alias a=b' >"$home/.bashrc"
  expect "it installs" pass "$(installer)"
  expect "the newest version" "$one" "$(installed)"
  # shellcheck disable=SC2016 # The new shell expands it.
  expect "a new terminal finds it" "$one" "$(env -i HOME="$home" PATH="$work/bin" sh -c '. "$HOME/.bashrc"; rusty-core --version')"
  expect "it says what it did not check" yes "$(says 'its signature was not checked, because the GitHub CLI (gh) is not installed')"
  expect "it says which file it changed" yes "$(says "line at the end of $home/.bashrc")"
  expect "the scenarios are there" v1.0.0 "$(cat "$home/.local/share/rusty-core/current/scenarios/one-ping.yaml")"
  expect "it leaves no temporary files" "" "$(find "$work" -mindepth 1 -maxdepth 1 -name 'tmp.*')"
  newest v1.1.0
  expect "it updates" pass "$(installer)"
  expect "to the newest version" "$two" "$(installed)"
  expect "and removes the old one" 1 "$(find "$home/.local/share/rusty-core" -name rusty-core -type f | wc -l)"
  expect "the startup file has one line of it" 1 "$(grep -c 'installer of rusty-core' "$home/.bashrc")"
  expect "an older version can be chosen" pass "$(installer --version 1.0.0)"
  expect "and is there" "$one" "$(installed)"
  for broken in SHA256SUMS .tar.gz; do
    echo "$broken" >"$work/broken"
    expect "a download of $broken that breaks off is an error" fail "$(installer --version v1.1.0)"
    expect "the version before it still works" "$one" "$(installed)"
  done
  echo nothing >"$work/broken"
  expect "it removes itself" pass "$(installer --uninstall)"
  expect "and leaves the file of the user" "./.bashrc alias a=b" "$(left) $(cat "$home/.bashrc")"
  expect "removing it twice is fine" pass "$(installer --uninstall)"
  newest v1.0.0

  fresh
  installer >/dev/null
  files=$home/.local/share/rusty-core/current
  mkdir "$files/runs"
  echo mine | tee "$files/runs/data" >"$files/scenarios/one-ping.yaml"
  installer --version v1.1.0 >/dev/null
  expect "an update keeps what the user added and changed" 2 "$(grep -rlx mine "$home/.local/share" | wc -l)"
  installer --uninstall >/dev/null
  installer --uninstall >/dev/null
  expect "so does removing it, also twice" 2 "$(grep -rlx mine "$home/.local/share" | wc -l)"
  expect "it says so" yes "$(says 'Kept what you added or changed')"
  mkdir "$home/.local/share/rusty-core/v1.0.0.abcdef"
  touch "$home/.local/share/rusty-core/v1.0.0.abcdef/"{half,.v1.0.0.abcdef.unfinished}
  installer --uninstall >/dev/null
  expect "it removes what a crash left" no "$([[ -e $home/.local/share/rusty-core/v1.0.0.abcdef ]] && echo yes || echo no)"

  fresh
  installer >/dev/null
  mkdir "$home/.local/share/rusty-core/"{v1.0.0.oldold,v1.0.0.newnew}
  for name in oldold newnew; do touch "$home/.local/share/rusty-core/v1.0.0.$name/.v1.0.0.$name.unfinished"; done
  touch -d '2 hours ago' "$home/.local/share/rusty-core/"{v1.0.0.oldold,v1.0.0.??????}
  touch "$home/.local/share/rusty-core/v1.0.0.newnew"
  installer >/dev/null
  expect "an update removes what an old crash left, but not what another run is making" "pass newnew" \
    "$(installer) $(cd "$home/.local/share/rusty-core" && find . -name 'v*' ! -name "$(readlink current)" | sed 's/.*\.//' | paste -sd ' ')"

  # What the user puts there can look like a version. One is a copy of ours.
  fresh
  installer >/dev/null
  files=$home/.local/share/rusty-core
  mkdir "$files/v1.0.0.backup"
  echo mine >"$files/v1.0.0.backup/notes"
  cp -r "$files/current/" "$files/v1.0.0.copied"
  touch -d '2 hours ago' "$files/"v*
  before=$(cd "$files" && find v1.0.0.backup v1.0.0.copied | sort)
  expect "an update leaves directories of the user alone" "pass $before" \
    "$(installer --version v1.1.0) $(cd "$files" && find v1.0.0.backup v1.0.0.copied | sort)"
  expect "so does removing it, and nothing else stays" "pass $before" \
    "$(installer --uninstall) $(cd "$files" && find . -mindepth 1 | sed 's,^\./,,' | sort)"
  expect "it says that too" yes "$(says "Kept $files/v1.0.0.backup, because it is not from this script")"

  fresh
  installer >/dev/null
  mv "$files/current/scenarios" "$home/moved"
  ln -s "$home/moved" "$files/current/scenarios"
  installer --uninstall >/dev/null
  expect "it does not follow links of the user" v1.0.0 "$(cat "$home/moved/one-ping.yaml")"

  # A mv that is interrupted once it has switched.
  fresh
  installer >/dev/null
  # shellcheck disable=SC2016 # For that script.
  printf '#!/bin/sh\n%s "$@"\ncase $* in */current) kill -TERM $PPID ;; esac\n' "$(command -v mv)" >"$work/interrupted/mv"
  ! $fakes || expect "an update that is interrupted right after the switch leaves a version that works" "fail $two" \
    "$(path=$work/interrupted:$work/bin installer --version v1.1.0) $(installed)"
  installer >/dev/null

  # A tar that is killed, and its shell too, so that nothing can clean up.
  fresh
  installer >/dev/null
  # shellcheck disable=SC2016 # For that script.
  printf '#!/bin/sh\nkill -KILL $PPID\n' >"$work/killed/tar"
  if $fakes; then
    expect "an update that is killed changes nothing" "fail $one 2" \
      "$(path=$work/killed:$work/bin installer --version v1.1.0) $(installed) $(find "$home/.local/share/rusty-core" -name 'v*.??????' | wc -l)"
    rm -r "$work"/tmp.*
    installer --uninstall >/dev/null
    expect "and what it left goes with the rest" "" "$(find "$home" -name 'v*')"
  fi

  fresh
  mkdir -p "$home/.local/share/rusty-core"
  echo mine >"$home/.local/share/rusty-core/current"
  expect "a file of the user is not replaced" "fail mine" "$(installer) $(cat "$home/.local/share/rusty-core/current")"

  fresh
  mkdir -p "$home/.local/bin" "$home/dotfiles"
  touch "$home/.local/bin/other" "$home/dotfiles/bashrc"
  ln -s dotfiles/bashrc "$home/.bashrc"
  installer >/dev/null
  installer --uninstall >/dev/null
  expect "the line stays while other programs need it" yes "$(says 'because other programs are there')"
  rm "$home/.local/bin/other"
  installer --uninstall >/dev/null
  expect "and goes later" "" "$(cat "$home/dotfiles/bashrc")"
  expect "a startup file that is a link stays one" dotfiles/bashrc "$(readlink "$home/.bashrc")"
  rm "$home/dotfiles/bashrc"
  installer >/dev/null
  installer --uninstall >/dev/null
  expect "also if it led nowhere, and again does" "dotfiles/bashrc ./.bashrc" "$(readlink "$home/.bashrc") $(left)"

  fresh
  touch "$home/.bashrc"
  installer >/dev/null
  installer --uninstall >/dev/null
  expect "an empty startup file of the user stays, and one that the script made goes" ./.bashrc "$(left)"

  # Each of these is what a login shell reads, and whether that reads .bashrc.
  for file in .profile:no .bash_profile:no .bash_profile:yes; do
    fresh
    [[ $file != .bash_profile:no ]] || echo true >"$home/.bash_profile"
    [[ $file != *:yes ]] || echo '. ~/.bashrc' >"$home/.bash_profile"
    installer >/dev/null
    expect "a login shell finds it with $file" "$one" "$(env -i HOME="$home" PATH="$work/bin" bash -lc 'rusty-core --version' 2>/dev/null)"
    expect "with one line in $file" "$([[ $file == *:yes ]] && echo 0 || echo 1)" "$(grep -c installer "$home/${file%:*}")"
    installer --uninstall >/dev/null
    expect "which goes again" "" "$(grep -rs installer "$home" || true)"
  done
  for login in zsh:.zshrc fish:.config/fish/conf.d/rusty-core.fish dash:.profile :.profile; do
    fresh
    file=${login#*:}
    login=${login%:*} installer >/dev/null
    expect "for the shell '${login%:*}' it changes $file" 1 "$(grep -c installer "$home/$file")"
    installer --uninstall >/dev/null
    expect "and removes that too" "" "$(left)"
  done
  unset login
  fresh
  installer --no-path >/dev/null
  expect "it can leave the startup file alone" no "$([[ -e $home/.bashrc ]] && echo yes || echo no)"
  fresh
  path=$home/.local/bin:$work/bin installer >/dev/null
  expect "it does so if the PATH is right" no "$([[ -e $home/.bashrc ]] && echo yes || echo no)"

  fresh
  mkdir -p "$home/.local/bin"
  echo mine >"$home/.local/bin/rusty-core"
  expect "another rusty-core is not replaced" "fail mine no" "$(installer) $(cat "$home/.local/bin/rusty-core") $(says Downloading)"
  installer --uninstall >/dev/null
  expect "nor removed" mine "$(cat "$home/.local/bin/rusty-core")"

  fresh
  mkdir -p "$home/first"
  printf '#!/bin/sh\n' >"$home/first/rusty-core"
  chmod +x "$home/first/rusty-core"
  expect "it says if another one starts instead" "pass yes" \
    "$(path=$home/first:$work/bin installer) $(says "still starts $home/first/rusty-core")"

  fresh
  expect "--verify needs gh" "fail nothing" "$(installer --verify) $(installed)"
  ln -s "$work/gh" "$work/bin/gh"
  expect "that is signed in" "fail yes" "$(installer --verify) $(says 'is not signed in')"
  touch "$work/signed-in"
  expect "a wrong signature is refused" "fail nothing" "$(installer) $(installed)"
  expect "unless nobody wants to know" pass "$(installer --no-verify)"
  touch "$work/genuine"
  expect "a right one is not" "pass yes" "$(installer --verify) $(says 'Its signature is valid')"
  expect "it has to be from the release workflow on main" yes "$(
    [[ $(<"$work/verified") == *"--source-ref refs/heads/main --signer-workflow aruizrab/rusty-core/.github/workflows/release.yml" ]] && echo yes)"
  installer --version v0.2.0 >/dev/null
  expect "or for the tag of v0.2.0" yes "$([[ $(<"$work/verified") == *"--source-ref refs/tags/v0.2.0 "* ]] && echo yes)"
  echo none >"$work/gh-flags"
  expect "an old gh is not used" "pass yes" "$(installer) $(says 'is too old')"

  fresh
  expect "a release under another name is refused" "fail nothing" "$(installer --version v1.2.0) $(installed)"
  expect "so is one that does not exist" "fail nothing" "$(installer --version v9.9.9) $(installed)"
  expect "and what is no version" $'fail\nyes' "$(installer --version 1.0/../x; says 'is not a version')"
  cp "$work/web/download/v1.1.0/SHA256SUMS" "$work/sums"
  cp "$work/web/download/v1.0.0/SHA256SUMS" "$work/web/download/v1.1.0/SHA256SUMS"
  expect "so is one that lists another version" "fail nothing" "$(installer --version v1.1.0) $(installed)"
  cp "$work/sums" "$work/web/download/v1.1.0/SHA256SUMS"
  sed -i -E "s/^[0-9a-f]+/$(printf '%064d' 0)/" "$work/web/download/v1.1.0/SHA256SUMS"
  expect "so is a file with another checksum" "fail yes" "$(installer --version v1.1.0) $(says 'its checksum is wrong')"
  cp "$work/sums" "$work/web/download/v1.1.0/SHA256SUMS"
  expect "nothing was left behind" "" "$(left)"
  if $fakes; then
    echo aarch64 >"$work/uname/-m"
    expect "it knows ARM64" "pass yes" "$(installer) $(says aarch64-unknown)"
    fresh
    echo riscv64 >"$work/uname/-m"
    expect "another processor is refused" "fail yes" "$(installer) $(says 'not for riscv64')"
    echo Darwin >"$work/uname/-s"
    expect "so is macOS" "fail yes" "$(installer) $(says 'no program for macOS')"
  fi

  fresh
  size=$(wc -c <install.sh) script=$work/part
  # After each line, and everywhere in the last ones.
  for end in $(grep --byte-offset '' install.sh | cut -d : -f 1) $(seq $((size - 40)) $((size - 2))); do
    head -c "$end" install.sh >"$script"
    installer >/dev/null
    [[ -z $(left) ]] || expect "a script that ends after $end octets does nothing" "" "$(left)"
  done
  echo "ok   half a script does nothing"
  script=''
done
