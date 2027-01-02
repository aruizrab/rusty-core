#!/usr/bin/env bash
# Do with a published release what the readme, docs/container.md and the quick start of that
# release tell its users, on the architecture of this machine. Best on a new one. The install script is the one
# next to this, because people always get that of main.
# Needs curl, jq, a signed-in gh, Docker, tshark 4.2 or later and the client of DuckDB, and a clone
# with the tag. It works for v0.3.0-rc.2 and later ones.
# Usage: scripts/check-published.sh <tag>
set -euo pipefail
cd "$(dirname "$0")/.."

tag=${1:?}
arch=$(uname -m)
work=$(mktemp -d)
server=''
trap '[[ -z $server ]] || kill "$server" || true; docker rm --force check-published >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
for file in README.md docs/container.md docs/control-api.md docs/quick-start.md; do
  git show "refs/tags/$tag:$file" >"$work/$(basename "$file")"
done

# Prints one of the blocks of commands below a heading.
block() { # file, heading, number
  awk -v heading="## $2" -v number="$3" '
    $0 == heading {found = 1} /^```$/ {inside = 0} inside && count == number
    found && /^```sh$/ {inside = 1; count++}' "$work/$1"
}

# Runs the first one, for this release and architecture.
follow() { # file, heading, option for each verification...
  local block
  block=$(block "$1" "$2" 1)
  [[ $block == *"gh attestation verify "* ]] || { echo "error: $1 does not say how to verify" >&2; exit 1; }
  block=$(sed -E "s/^tag=v[^ ]*/tag=$tag/; s/(rusty-core:)v[^ ]*/\1$tag/; s/x86_64/$arch/" <<<"$block")
  block=${block/attestation verify/attestation verify ${3:-}}
  echo "$block"
  (cd "$work" && bash -euo pipefail -c "$block")
}

# Does what docs/control-api.md shows with a server that is starting, and calls it over gRPC too.
control() { # file with the output of the server, name of the server
  local token block
  rm -f "$work/headers" # Of the server before.
  for _ in {1..100}; do
    token=$(sed -n 's/^token //p' "$1")
    [[ -z $token ]] || break
    sleep 0.1
  done
  block=$(block control-api.md "Try it" 2 | sed "s/^token=[^ ]*/token=$token/; s/curl /curl --fail-with-body /")
  # The call over gRPC has an empty message. Only a call that worked ends with status 0.
  if ! (cd "$work/$name" && bash -euo pipefail -c "$block") >"$work/answers" ||
    ! grep --quiet '"phone-1","RegistrationRequest"' "$work/answers" ||
    ! printf '\0\0\0\0\0' | curl --silent --show-error --http2-prior-knowledge --data-binary @- \
      --output /dev/null --dump-header "$work/headers" --header "Authorization: Bearer $token" \
      --header "Content-Type: application/grpc" --header "TE: trailers" \
      http://127.0.0.1:5117/rusty_core.control.v1alpha1.ControlService/Hello ||
    ! grep --quiet '^grpc-status: 0' "$work/headers"; then
    cat "$1" "$work/answers" >&2
    [[ ! -e $work/headers ]] || cat "$work/headers" >&2
    echo "error: $2 does not answer as docs/control-api.md says" >&2
    exit 1
  fi
  echo "$2 answers over REST and gRPC"
}

# Main may have moved on since the release, so its readme can say something else. Before v0.4.0, the readme did not
# have the install script.
mkdir "$work/home" "$work/try"
readme=README.md
[[ $(block README.md "Try it" 1) == *"/main/install.sh | sh"* ]] || { cp README.md "$work/main.md"; readme=main.md; }
steps=$(block "$readme" "Try it" 1)
[[ $steps == "curl -fsSL https://raw.githubusercontent.com/aruizrab/rusty-core/main/install.sh | sh"$'\n'* ]] ||
  { echo "error: $readme does not begin with the install script" >&2; exit 1; }
echo "$steps"
steps="sh '$PWD/install.sh' --version $tag --verify"$'\n'${steps#*$'\n'}
(
  export HOME=$work/home SHELL=/bin/bash
  (cd "$work/try" && bash -euo pipefail -c "$steps") | tee "$work/tried" | grep -v '^[0-9]'
  bash -ic 'rusty-core --version' # In a new terminal.
  sh install.sh --uninstall
  [[ -z $(find "$HOME/.local" ! -type d -path '*rusty-core*') ]]
)
end=$(grep --fixed-strings '  end: ' "$work/$readme")
grep --quiet --line-regexp --fixed-strings "$end" "$work/tried" || { echo "error: $readme shows another end: $end" >&2; exit 1; }

name=rusty-core-$tag-$arch-unknown-linux-musl
for file in "$name.tar.gz" SHA256SUMS; do
  curl --fail --silent --show-error --location --retry 3 --output "$work/$file" \
    "https://github.com/aruizrab/rusty-core/releases/download/$tag/$file"
done
(cd "$work" && sha256sum --check --ignore-missing SHA256SUMS)
follow README.md "Download and verify"
follow README.md "Download and verify" "--predicate-type https://cyclonedx.org/bom"

tar --extract --gzip --file "$work/$name.tar.gz" --directory "$work"
version=$("$work/$name/rusty-core" --version)
[[ $version == "rusty-core ${tag#v}+"* ]] || { echo "error: $tag has $version" >&2; exit 1; }
PROGRAM=$work/$name scripts/check-quick-start.sh "$work/quick-start.md"
for scenario in "$work/$name"/scenarios/*.yaml; do # A mistake of a compiler or a library can show only in some.
  file=$(basename "$scenario" .yaml)
  "$work/$name/rusty-core" sim "$scenario" "$work/runs/$file" >"$work/ran" 2>&1 ||
    { echo "error: $file.yaml ended with $?:" >&2; tail -n 5 "$work/ran" >&2; exit 1; }
  echo "$file: $(tail -n 1 "$work/ran" | sed 's/^recorded in .*, //')"
done

: >"$work/server"
"$work/$name/rusty-core" serve >"$work/server" 2>&1 &
server=$!
control "$work/server" "the program"
kill "$server"
wait "$server"
server=''

image=ghcr.io/aruizrab/rusty-core:$tag
docker pull "$image"
follow container.md Verify
follow container.md Verify "--predicate-type https://cyclonedx.org/bom"
[[ $(docker run --rm "$image" --version) == "$version" ]] || { echo "error: the image has another program" >&2; exit 1; }
docker run --rm "$image" sim scenarios/one-ping.yaml | tail -n 1
: >"$work/server"
docker run --detach --name check-published --network host "$image" serve >/dev/null
docker logs --follow check-published >"$work/server" 2>&1 &
control "$work/server" "the image"
docker stop check-published >/dev/null
steps=$(block container.md "Connect simulators" 1)
if [[ $steps == tag=* ]]; then # Up to v0.3.0, it built the image.
  steps=tag=$tag$'\n'${steps#*$'\n'}
  echo "$steps"
  # shellcheck disable=SC2016 # That shell expands it.
  (cd "$work" && bash -euo pipefail -c "$steps"'
    trap "docker compose --profile core down" EXIT
    docker compose --profile core up --detach --no-build
    for _ in {1..100}; do
      ! docker compose --profile core logs core | grep --quiet " n2 .* using " || exit 0
      sleep 0.1
    done
    docker compose --profile core logs core
    exit 1')
fi
latest=$(gh api repos/aruizrab/rusty-core/releases/latest --jq .tag_name)
if [[ $tag == "$latest" ]]; then # The newest official one.
  docker pull "${image%:*}:latest"
  [[ $(docker run --rm "${image%:*}:latest" --version) == "$version" ]] || { echo "error: the image latest is another version" >&2; exit 1; }
fi
echo "$tag works as its documentation says, on $arch"
