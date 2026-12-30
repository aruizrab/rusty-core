#!/usr/bin/env bash
# Tests for isolated.sh: what a command in it can and cannot reach. Needs bubblewrap and Python.
# Run it as root too: only root can find some of the holes.
set -euo pipefail
cd "$(dirname "$0")/.."

outside=$(mktemp -d "$HOME/isolated-test.XXXXXX") # Not in /tmp, which is hidden for another reason.
port_file=$outside/port
python3 - "$outside/socket" "$port_file" <<'EOF' &
import socket, sys, time
unix = socket.socket(socket.AF_UNIX)
unix.bind(sys.argv[1])
unix.listen()
tcp = socket.create_server(("127.0.0.1", 0))
with open(sys.argv[2], "w") as file:
    print(tcp.getsockname()[1], file=file)
time.sleep(600)
EOF
server=$!
trap 'kill "$server" 2>/dev/null || true; rm -rf "$outside" target/isolated/isolated-test' EXIT
for _ in {1..100}; do [[ -s $port_file ]] && break; sleep 0.1; done
port=$(<"$port_file")
echo secret >"$outside/file"

expect() { # name, yes or no, command
  local got=no output
  if output=$(scripts/isolated.sh bash -c "echo started; $3" <"$outside/file" 2>&1); then got=yes; fi
  # Otherwise everything that should not work would pass if the script itself failed.
  if [[ $output != started* ]]; then
    printf 'FAIL %s: it did not start\n%s\n' "$1" "$output" >&2
    exit 1
  fi
  if [[ $2 != "$got" ]]; then
    echo "FAIL $1: expected $2, got $got" >&2
    exit 1
  fi
  echo "ok   $1"
}
connect() { # family, address
  echo "python3 -c 'import socket; socket.socket(socket.$1).connect($2)'"
}
export GH_TOKEN=not-a-real-token
exec 9<"$outside/file"

# First that the test itself would notice: outside, all of this works.
bash -c "$(connect AF_UNIX "\"$outside/socket\"")"
bash -c "$(connect AF_INET "(\"127.0.0.1\", $port)")"

expect "it sees no token in its environment" no "[[ -v GH_TOKEN ]]"
expect "it sees no token in that of a process" no "grep --text --quiet '$GH_TOKEN' /proc/[0-9]*/environ"
expect "it sees the environment of each process" yes "cat /proc/[0-9]*/environ >/dev/null"
expect "it inherits no open file" no "cat <&9"
expect "it inherits no input" no "read -r"
for output in 1 2; do
  # The program script gives it a terminal, and types what is in the file.
  heard=$(script --quiet --command "scripts/isolated.sh bash -c 'echo started; read -t 5 -r line <&$output; echo \"heard \$line\"'" \
    /dev/null <"$outside/file")
  if [[ $heard != *started* || $heard == *"heard secret"* ]]; then
    printf 'FAIL it does not hear what is typed, through output %s\n%s\n' "$output" "$heard" >&2
    exit 1
  fi
  echo "ok   it does not hear what is typed, through output $output"
  # The terminal closes with the script, so what is not shown by then is lost.
  shown=$(script --quiet --return --command "scripts/isolated.sh bash -c '{ seq 1 20000; echo last line; } >&$output; exit 3'" \
    /dev/null </dev/null) && status=0 || status=$?
  if [[ $shown != *"last line"* || $status != 3 ]]; then
    echo "FAIL a terminal shows all of output $output, and the exit code is passed on: got $status" >&2
    exit 1
  fi
  echo "ok   a terminal shows all of output $output, and the exit code is passed on"
done
expect "it sees no process of outside" no "[[ -e /proc/$server ]]"
expect "it reads no other file" no "cat '$outside/file'"
expect "it reaches no socket file" no "$(connect AF_UNIX "\"$outside/socket\"")"
expect "it reaches no port of this computer" no "$(connect AF_INET "(\"127.0.0.1\", $port)")"
expect "it has no way to other computers" no "grep -qv '^ *lo:' <(tail -n +3 /proc/net/dev)"
expect "it has no rights of root" yes "grep -q '^CapEff:[[:space:]]*0*$' /proc/self/status"
expect "it does not change settings of the kernel" no ": >>/proc/sys/kernel/core_pattern"
expect "it finds nothing else to write to in /proc" no \
  "find /proc -path '/proc/[0-9]*' -prune -o -type f -writable -print | grep -q ."
expect "it can use its own loopback" yes "python3 -c '
import socket
server = socket.create_server((\"127.0.0.1\", 0))
socket.create_connection(server.getsockname())'"
expect "it reads the repository" yes "grep -q workspace Cargo.toml"
expect "it does not change the repository" no "touch isolated-test"
expect "it does not change the settings of Git" no "git config isolated.test 1"
# shellcheck disable=SC2016 # The shell inside knows where that is.
expect "it does not change the programs of Cargo" no 'touch "$CARGO_HOME/bin/isolated-test"'
# shellcheck disable=SC2016
expect "it does not change downloaded dependencies" no 'touch "$CARGO_HOME/registry/isolated-test"'
expect "it writes to target" yes "touch target/isolated-test"
expect "what it writes is in target/isolated" yes "[[ -e target/isolated-test && ! -e target/isolated ]]"
[[ -e target/isolated/isolated-test ]]
expect "it builds" yes "cargo check --locked --package rusty-core-types"
expect "a failure is passed on" no "exit 1"
