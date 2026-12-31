#!/usr/bin/env bash
# Run a command where code of dependencies cannot do harm: without network, access tokens
# and the rest of your home directory. docs/dependencies.md says when, and what it can still
# read. Needs bubblewrap, so Linux.
# Usage, inside the repository: scripts/isolated.sh cargo test --workspace --locked
#
# The command sees this repository, but can only write to target/, which is target/isolated
# outside. Never run anything from there without this script.
set -euo pipefail
[[ $# -gt 0 ]] || { echo "usage: scripts/isolated.sh COMMAND [ARGUMENT...]" >&2; exit 2; }
command -v bwrap >/dev/null || { echo "bwrap is missing. Install the package bubblewrap." >&2; exit 2; }
# From the current directory, so that the script of main can check another branch.
root=$(git rev-parse --show-toplevel)
git=$(git rev-parse --path-format=absolute --git-common-dir)
cargo=${CARGO_HOME:-$HOME/.cargo}
rustup=${RUSTUP_HOME:-$HOME/.rustup}
cd "$root"

# Downloads the dependencies, which runs none of their code. A change of Cargo.lock that is
# still missing belongs in the commit, so it is an error here.
for manifest in Cargo.toml fuzz/Cargo.toml; do
  [[ ! -f $manifest ]] || cargo fetch --quiet --locked --manifest-path "$manifest"
done
mkdir -p target/isolated

# Of Cargo's directory only what builds need, because its access tokens are there too.
# The command would inherit what the caller has open, which can be a connection.
exec </dev/null
# A terminal can be read through the output too, and gives what somebody types.
pipes=()
[[ ! -t 1 ]] || { exec > >(cat); pipes+=($!); }
[[ ! -t 2 ]] || { exec 2> >(cat >&2); pipes+=($!); }
for file in "/proc/$$/fd/"*; do
  number=${file##*/}
  ((number <= 2)) || exec {number}>&-
done

# bwrap itself stays inside as process 1, where the command can read its environment. So bwrap
# must not get ours, and --clearenv is not enough.
# Without --cap-drop and --remount-ro, root could change settings of the kernel, which is shared.
status=0
env -i "PATH=$PATH" bwrap --cap-drop ALL --unshare-all --unshare-user --disable-userns --die-with-parent --new-session \
  --clearenv \
  --setenv PATH "$cargo/bin:$PATH" --setenv HOME /tmp/home --setenv TERM "${TERM:-dumb}" \
  --setenv CARGO_HOME "$cargo" --setenv RUSTUP_HOME "$rustup" \
  --setenv CARGO_NET_OFFLINE true --setenv CARGO_TARGET_DIR "$root/target" \
  --ro-bind /usr /usr --ro-bind /etc /etc --ro-bind-try /opt /opt \
  --symlink usr/bin /bin --symlink usr/sbin /sbin --symlink usr/lib /lib --symlink usr/lib64 /lib64 \
  --proc /proc --remount-ro /proc --dev /dev --tmpfs /tmp --dir /tmp/home \
  --ro-bind "$rustup" "$rustup" --ro-bind "$cargo/bin" "$cargo/bin" \
  --ro-bind-try "$cargo/registry" "$cargo/registry" --ro-bind-try "$cargo/git" "$cargo/git" \
  --ro-bind "$git" "$git" --ro-bind "$root" "$root" --bind "$root/target/isolated" "$root/target" \
  --chdir "$root" -- "$@" || status=$?

# If we were the first process of the terminal, it closes with us, and what is still in a pipe is lost.
exec >&- 2>&-
((${#pipes[@]} == 0)) || wait "${pipes[@]}" || true
exit "$status"
