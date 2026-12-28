#!/usr/bin/env bash
# Check the container image: its size, its user and its rights, and that the core runs in it.
# Usage: scripts/check-image.sh [image]
# Without a name it builds the image. Needs Docker.
set -euo pipefail
cd "$(dirname "$0")/.."

image=${1:-rusty-core}
[[ $# -gt 0 ]] || docker build --tag "$image" .
most=60000000 # docs/goals.md

work=$(mktemp -d)
chmod 755 "$work" # The user of the image reads it too.
container=rusty-core-check-$$
trap 'docker rm --force "$container" "$container-files" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
fail() { echo "error: $1" >&2; exit 1; }

# All of its files, not compressed.
docker create --name "$container-files" "$image" >/dev/null
docker export --output "$work/files.tar" "$container-files"
size=$(stat --format %s "$work/files.tar")
((size <= most)) || fail "the image has $size octets, and at most $most are allowed"
tar --list --file "$work/files.tar" >"$work/files"
! grep --extended-regexp '(^|/)(sh|bash|busybox)$' "$work/files" || fail "the image has a shell"
# Nothing below notices this where the kernel has SCTP.
grep --quiet --text --fixed-strings SCHILY.xattr.security.capability "$work/files.tar" ||
  fail "the program may not open raw sockets as a normal user"
user=$(docker image inspect --format '{{.Config.User}}' "$image")
[[ $user == 65532:65532 ]] || fail "the image runs as '$user' and not as a normal user"

# A simulation needs no rights at all, and records into a new volume.
printed=$(docker run --rm --cap-drop ALL --security-opt no-new-privileges --read-only --network none \
  --volume /runs "$image" sim scenarios/one-ping.yaml runs/first)
[[ $printed == *"1 of 1 phones registered, 1 data sessions open, 2 pings answered"*"recorded in runs/first"* ]] ||
  fail "the scenario ended with: $(tail -n 2 <<<"$printed")"

# It hands recordings to a program, although there is no shell that could start it.
cat >"$work/take.c" <<'END'
#include <stdio.h>
int main(int count, char **words) {
  char new[4096];
  snprintf(new, sizeof new, "%s.taken", words[1]);
  return count == 2 ? rename(words[1], new) : 1;
}
END
gcc -static -o "$work/take" "$work/take.c"
printed=$(docker run --rm --cap-drop ALL --security-opt no-new-privileges --read-only --network none \
  --volume /runs --volume "$work/take:/take:ro" "$image" \
  batch --record runs/many --then /take scenarios/one-ping.yaml)
[[ $printed == *"1 of 1 runs succeeded"* ]] || fail "a program cannot take a recording: $printed"

# As the only process of a container, it has to react to signals by itself.
sed 's/at: 60s/at: 86400s/' scenarios/first-dataset.yaml >"$work/long.yaml"
chmod 644 "$work/long.yaml"
docker run --detach --name "$container" --volume "$work/long.yaml:/long.yaml:ro" "$image" sim /long.yaml >/dev/null
docker stop "$container" >/dev/null
status=$(docker inspect --format '{{.State.ExitCode}}' "$container")
[[ $status == 143 ]] || fail "docker stop ends a simulation with status $status"
docker rm "$container" >/dev/null

cat >"$work/core.yaml" <<'END'
format: 1
network: {plmn: 999-70, slices: [1]}
END
cat >"$work/keys.yaml" <<END
format: 1
subscribers:
  - {supi: imsi-999700000000001, k: $(openssl rand -hex 16), opc: $(openssl rand -hex 16)}
END
chmod 644 "$work"/*.yaml

# Starts the core with these options for Docker, and waits until its log has the pattern.
expect() { # pattern, option...
  local pattern=$1
  shift
  docker run --detach --name "$container" "$@" --volume "$work:/etc/rusty-core:ro" "$image" \
    run /etc/rusty-core/core.yaml /etc/rusty-core/keys.yaml >/dev/null
  for _ in {1..50}; do
    docker logs "$container" >"$work/log" 2>&1
    ! grep --quiet --extended-regexp "$pattern" "$work/log" || return 0
    sleep 0.1
  done
  cat "$work/log" >&2
  fail "the core with '$*' does not say '$pattern'"
}

# Which SCTP it uses depends on the kernel of this machine (docs/sctp.md).
works='using (our own SCTP|the SCTP of the kernel)'
for options in "" "--cap-drop ALL --cap-add NET_RAW --security-opt no-new-privileges --read-only"; do
  # shellcheck disable=SC2086 # Several options.
  expect "$works" $options
  docker stop "$container" >/dev/null
  status=$(docker inspect --format '{{.State.ExitCode}}' "$container")
  [[ $status == 0 ]] || fail "the core ended with status $status"
  docker rm "$container" >/dev/null
done
# Without the right it still starts, and says if there is no SCTP.
expect "$works|SCTP does not work" --cap-drop ALL --security-opt no-new-privileges

echo "the image is fine, with $size octets"
