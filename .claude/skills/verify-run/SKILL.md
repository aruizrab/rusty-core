---
name: verify-run
description: "Check a change to the command run of Rusty Core, the core in real time with real sockets, by starting it and trying to break it. Use for changes to run, its configuration and key files, SCTP, N2, N3 or N6 sockets, but not for docs, tests or CI alone."
---

Do this as [verify](../verify/SKILL.md) says, with these differences. [docs/run.md](../../../docs/run.md) describes
the command.

## 1. Build and start

`run` needs Linux and a feature that is off by default. A build without it replaces the program:

```sh
cargo build --release --features run
core=$PWD/target/release/rusty-core
out=$(mktemp -d)
cat >"$out/core.yaml" <<'END'
format: 1
network: {plmn: 999-70, slices: [1]}
capture: {interfaces: [n2, n3, n4]}
END
cat >"$out/keys.yaml" <<END
format: 1
subscribers:
  - {supi: imsi-999700000000001, k: $(openssl rand -hex 16), opc: $(openssl rand -hex 16)}
END
chmod 600 "$out/keys.yaml"
"$core" run "$out/core.yaml" "$out/keys.yaml" "$out/run" >"$out/log" 2>&1 & pid=$!
sleep 1; cat "$out/log"                                                  # The line with n2 says which SCTP it uses.
```

It needs root or `cap_net_raw`, unless the kernel has SCTP. Stop it with `kill -INT $pid; wait $pid; echo $?`. That
should print 0 and finish the recording.

## 2. Send it something

While it runs, send packets from a script, for example to N3. This one is an echo request, and gets an answer:

```sh
python3 - <<'END'
import socket
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.settimeout(2)
s.sendto(bytes.fromhex("320100040000000000010000"), ("127.0.0.5", 2152))
print(s.recv(100).hex())
END
cat "$out/log"
```

A whole gNB with a phone runs outside of a virtual machine that has the core. It needs the packages that
[check-sctp.sh](../../../scripts/check-sctp.sh) lists. The first time takes some minutes, later ones less than one:

```sh
scripts/check-sctp.sh over_our_own_sctp_to_a_real_network    # A test in crates/native/rusty-core/tests/run.
```

To see something else there, the author can change that test for the moment, without a commit. A tester changes nothing
and says in the report what this did not show.

## 3. Try to break it

Besides what `verify` lists:

- Garbage, empty and very large packets on each open port, and many of them.
- A second program on the same addresses, and a restart right after the end.
- An address that the machine does not have, a key file that others can read, wrong keys.
- An interrupt during the start, during traffic, and twice.
- `run` in a program without the feature, and `sim` in one with it.
- Keys and permanent identities must appear neither in the log nor in the recording.
