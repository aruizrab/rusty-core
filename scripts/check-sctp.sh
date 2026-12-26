#!/usr/bin/env bash
# Compare our SCTP with that of the Linux kernel, in both roles, and check which of them the
# core uses where, and connect a radio and a phone to `rusty-core run`. The kernel runs in a virtual machine, because where it has SCTP it answers
# our packets too.
# Usage: scripts/check-sctp.sh [name of a test]
#
# Needs gcc, zstd, and the Ubuntu packages qemu-system-x86, busybox-static and cpio.
# Without /dev/kvm it works too, but takes some minutes.
set -euo pipefail
cd "$(dirname "$0")/.."
sources=$PWD/crates/pure/sctp/tests/kernel
export SCTP_VM=$PWD/target/sctp-vm
mkdir -p "$SCTP_VM"

# The kernel of the current Ubuntu, unpacked but not installed.
kernel=$(apt-cache depends linux-image-generic | sed -n 's/.*Depends: linux-image-\([0-9].*\)/\1/p' | head -n1)
[ -n "$kernel" ] || { echo "error: apt knows no kernel" >&2; exit 1; }
files=("$SCTP_VM/$kernel/boot/vmlinuz-$kernel")
for module in lib/libcrc32c net/ipv4/udp_tunnel net/ipv6/ip6_udp_tunnel net/sctp/sctp; do
  files+=("$SCTP_VM/$kernel/lib/modules/$kernel/kernel/$module.ko.zst")
done
# The cache of CI keeps the directories of target/, but not files that Cargo doesn't know.
if ! ls "${files[@]}" >/dev/null 2>&1; then
  (cd "$SCTP_VM" && apt-get download "linux-image-$kernel" "linux-modules-$kernel")
  rm -rf "$SCTP_VM/unpacked" "${SCTP_VM:?}/$kernel"
  for package in "$SCTP_VM"/linux-*"$kernel"_*.deb; do
    dpkg -x "$package" "$SCTP_VM/unpacked"
    rm "$package"
  done
  mv "$SCTP_VM/unpacked" "$SCTP_VM/$kernel"
fi
ln -sfn "$kernel/boot/vmlinuz-$kernel" "$SCTP_VM/kernel"

root=$(mktemp -d)
chmod 755 "$root" # Normal users of the machine need it too.
trap 'rm -rf "$root"' EXIT
mkdir -p "$root"/{bin,dev,modules,proc,sys}
cp "$(command -v busybox)" "$root/bin/busybox"
gcc -static -O2 -Wall -Wextra -Werror -o "$root/bin/peer" "$sources/peer.c"
gcc -static -O2 -Wall -Wextra -Werror -o "$root/bin/user" crates/native/transport/tests/node/user.c
install -m 755 "$sources/init.sh" "$root/init"
zstd -dq --output-dir-flat "$root/modules" "${files[@]:1}"
install -m 755 "$sources/load.sh" "$root/modules/load"
# The machine has no libraries.
target=$(rustc -vV | sed -n 's/^host: //p')
RUSTFLAGS='-C target-feature=+crt-static' \
  cargo build --locked -p rusty-core-transport -p rusty-core --features rusty-core/run \
  --example echo --bin rusty-core --target "$target"
# The machine has little memory, and that is where its files are.
strip -o "$root/bin/echo-n2" "target/$target/debug/examples/echo"
strip -o "$root/bin/rusty-core" "target/$target/debug/rusty-core"
# A test inside of the program needs the rights of root, which it has in the machine.
tests=$(RUSTFLAGS='-C target-feature=+crt-static' \
  cargo test --locked -p rusty-core --features run --bin rusty-core --target "$target" --no-run --color never 2>&1 |
  tee /dev/stderr | sed -n 's/^ *Executable .*(\(.*\))$/\1/p')
strip -o "$root/bin/unit-tests" "$tests"
(cd "$root" && find . | cpio --quiet -o -H newc | gzip -1) >"$SCTP_VM/files"

cargo test --locked -p rusty-core-sctp -p rusty-core-transport -p rusty-core \
  --features rusty-core/run --test kernel --test node --test run -- \
  --ignored "$@"
