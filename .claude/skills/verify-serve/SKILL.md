---
name: verify-serve
description: "Check a change to the command serve of Rusty Core, the control API over gRPC and REST, by calling it and trying to break it. Use for changes to the API, its server, its configuration or what its answers show, but not for docs, tests or CI alone."
---

Do this as [verify](../verify/SKILL.md) says, with these differences. [docs/control-api.md](../../../docs/control-api.md)
describes the command, with examples for both kinds of clients.

## 1. Build and start

```sh
cargo build --release
core=$PWD/target/release/rusty-core
out=$(mktemp -d)
"$core" serve >"$out/log" 2>&1 &
server=$!
sleep 1
token=$(awk '/^token/ { print $2 }' "$out/log")
api=http://127.0.0.1:5117/v1alpha1
call() { curl -sS -m 10 -H "Authorization: Bearer $token" "$@"; echo; }
call "$api/hello"
jq -Rs '{scenario: .}' scenarios/one-ping.yaml | call --json @- "$api/runs"
call -X POST "$api/runs/run-1:play"
call "$api/runs/run-1/events" | jq -c '.result.events[] | [.time_ns, .node, .kind, .name]' | tail -n 5
kill "$server"; wait "$server"    # Ends within a second, with 0.
```

If something else uses the port, set another with `listen` in a configuration.

## 2. Look at it from another side

- `StreamLabeledEvents` has the same events as `sim` records of the same scenario. No other call names a fault, except `SaveRun`.
- The same call over gRPC, REST and [`rusty-core call`](../../../docs/control-api.md#command-line) says the same.
  `pip install grpcio-tools` is enough for a client of gRPC.

## 3. Try to break it

- **Who may call:** no token, a wrong one, one in the wrong place, `Host` and `Origin` of another website, other machines.
- **Calls:** a missing, repeated, unknown or huge field, JSON that is none, a wrong verb or path, a run that is gone.
- **Order:** play twice, pause what has ended, delete a run while it plays or somebody streams it, more runs than the limit.
- **Clients:** many at once, one that stops reading, one that goes away in the middle, one that sends nothing.
- **Recordings:** no configuration, a full or missing disk, limits that are reached, a run that is deleted or a core that ends
  while it records, two servers with the same directory.
- **Configuration:** wrong values, missing files, a certificate that does not fit its key, a port that is in use.
