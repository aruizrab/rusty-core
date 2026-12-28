#!/usr/bin/env bash
# Install or download Ubuntu packages in CI, also when a mirror is slow. apt leaves a mirror only after an
# error, but one that sent 35 kB/s ended whole jobs. So a mirror gets 30 seconds, and then the next one goes on
# with the packages that are still missing. The last one has no limit but that of the job.
# Usage: scripts/apt-get.sh install PACKAGE...
#        scripts/apt-get.sh download PACKAGE...   into the current directory, without root
set -euo pipefail

mirrors=${APT_MIRRORS:-/etc/apt/apt-mirrors.txt} # The machines of GitHub have this list. Others stay as they are.
seconds=${APT_SECONDS:-30}

fetch() { # command
  local count=0 try
  [[ ! -f $mirrors ]] || count=$(grep -c . "$mirrors")
  for ((try = 1; try < count; try++)); do
    # Without the option, apt-get calls an update a success that failed.
    if "${as[@]}" timeout --kill-after=5 "$seconds" "$@" -o APT::Update::Error-Mode=any; then return; fi
    echo "warning: $(awk 'NF { print $1; exit }' "$mirrors") failed or was too slow, trying the next mirror" >&2
    awk 'NF { url[n++] = $1 } END { for (i = 1; i <= n; i++) print url[i % n] "\tpriority:" i }' "$mirrors" |
      sudo tee "$mirrors.new" >/dev/null
    sudo mv "$mirrors.new" "$mirrors"
  done
  "${as[@]}" "$@"
}

command=$1
shift
case $command in
install)
  as=(sudo env DEBIAN_FRONTEND=noninteractive)
  fetch apt-get update
  # Without an update of the packages named here, if the machine has them. A new package can still need others.
  options=(install --yes --no-install-recommends --no-upgrade)
  fetch apt-get "${options[@]}" --download-only "$@"
  "${as[@]}" apt-get "${options[@]}" "$@" # Without a limit, because stopping it here would leave half a package.
  ;;
download)
  as=(env)
  fetch apt-get download "$@"
  ;;
*)
  echo "error: unknown command $command" >&2
  exit 1
  ;;
esac
