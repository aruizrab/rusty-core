# In a container

The [Dockerfile](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/Dockerfile) packs the program into an image of about 25 MB: one static binary, the example
scenarios and nothing else that runs, not even a shell. It needs no kernel module, no device and no preparation of the
machine.

Each release after v0.2.0 has an image, for x86-64 and ARM64: `ghcr.io/aruizrab/rusty-core:v0.11.0-rc.1` for that version, and
`latest` for the newest official one. It holds the signed programs of the release, with the licenses of all that is in
them.

```sh
docker pull ghcr.io/aruizrab/rusty-core:latest
docker tag ghcr.io/aruizrab/rusty-core:latest rusty-core # The name that the rest of this page uses.
```

Read [who may attach](run.md#who-may-attach) before others can reach the command [`run`](run.md).

## Verify

This checks that our release workflow made the image, and prints its version. It needs the
[GitHub CLI](https://cli.github.com), signed in to any account:

```sh
image=ghcr.io/aruizrab/rusty-core:v0.11.0-rc.1
gh attestation verify "oci://$image" --repo aruizrab/rusty-core \
  --signer-workflow aruizrab/rusty-core/.github/workflows/release.yml \
  --source-ref refs/heads/main
docker run --rm "$image" --version
```

Add `--predicate-type https://cyclonedx.org/bom` to check the signed lists of the crates in it (SBOM), one for each
architecture. A name such as `v0.3.0` could be given to another image later. So for something that has to stay the same,
use the digest that `docker pull` prints, as in `ghcr.io/aruizrab/rusty-core@sha256:...`.

## Simulate

```sh
docker run --rm rusty-core sim scenarios/one-ping.yaml
```

To keep the [recording](datasets.md), give the container a directory of yours as `/runs`, and run as yourself so that
the files are yours. The name of a recording has to begin with `runs/`. A scenario of your own comes in the same way:

```sh
mkdir -p runs
docker run --rm --user "$(id -u):$(id -g)" --volume "$PWD/runs:/runs" --volume "$PWD/scenarios:/mine:ro" \
  rusty-core sim /mine/traffic.yaml runs/first
```

## A program for each recording

[`batch --then`](scenarios.md#a-program-of-your-own) starts a program of yours, which has to be in the image too. This one
has no shell, so it only runs a program without libraries. For a script, take an image that has what the script needs,
and add the core to it. In a new directory, save `send.sh` from [the example](scenarios.md#a-program-of-your-own), your
scenarios in `scenarios`, and this as `Dockerfile`:

```dockerfile
FROM debian:trixie-slim
COPY --from=rusty-core /rusty-core /usr/local/bin/
COPY --chmod=755 send.sh /usr/local/bin/
USER 65532:65532
ENTRYPOINT ["rusty-core"]
```

With a static program instead, `FROM rusty-core` and one `COPY` are enough.

```sh
mkdir -p runs archive
docker build --tag my-batch .
docker run --rm --user "$(id -u):$(id -g)" --volume "$PWD/runs:/runs" --volume "$PWD/archive:/archive" --env ARCHIVE=/archive \
  --volume "$PWD/scenarios:/scenarios:ro" my-batch \
  batch --seeds 1-100 --record /runs/many --then send.sh --then-delete /scenarios/one-ping.yaml
```

## Connect simulators

[compose.yaml](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/compose.yaml) has three profiles, for Docker Compose on Linux. This gets the files that they need and the image of the
same release, under the names that Compose looks for:

```sh
tag=v0.11.0-rc.1
curl -fsSL https://github.com/aruizrab/rusty-core/archive/refs/tags/$tag.tar.gz | tar -xz
cd rusty-core-${tag#v}
docker pull ghcr.io/aruizrab/rusty-core:$tag
docker tag ghcr.io/aruizrab/rusty-core:$tag rusty-core-core
docker tag ghcr.io/aruizrab/rusty-core:$tag rusty-core-core-for-simulators
```

Without the last three lines, Compose builds the core from source. In that directory, start one of these. Ctrl+C ends it.

| Command | Starts |
|---|---|
| `docker compose --profile core up` | The core, which waits for radios at `10.200.53.10` |
| `docker compose --profile ueransim up` | The core at `10.200.53.11`, a radio with two phones of [UERANSIM](https://github.com/aligungr/UERANSIM), which is built from its source first, and a server. One phone uses 5G-AKA and the other EAP-AKA' |
| `docker compose --profile packetrusher up` | The same with [PacketRusher](https://github.com/HewlettPackard/PacketRusher), which its authors publish as an image. Both phones use 5G-AKA |

A phone of UERANSIM is a network device in its container. This one pings the server and gets a page from it, both through the core:

```sh
docker compose --profile ueransim exec phones ping -c 3 -I uesimtun0 10.200.53.30
docker compose --profile ueransim exec phones curl --interface uesimtun0 --output /dev/null http://10.200.53.30/data
```

The device `uesimtun0` is there once the log says that a phone has its data session. Phones also reach public addresses
through the core. `nr-cli` of UERANSIM controls them:

```sh
docker compose --profile ueransim exec phones nr-cli imsi-999700000000001 -e "deregister disable-5g"
```

With PacketRusher, the container is `packetrusher` and the device of the first phone `gtp00000000003`. The second command
lets that phone leave:

```sh
docker compose --profile packetrusher exec packetrusher ping -c 3 -I gtp00000000003 10.200.53.30
docker compose --profile packetrusher exec packetrusher packetrusher control --socket /tmp/control --ue 1 --action deregister
```

`scripts/check-simulators.sh` does all this and more, and runs in CI for every pull request.

- Both simulators use the SCTP of the kernel, so these profiles need a kernel that has it. Ubuntu's loads it when a program
  asks. Otherwise `sudo modprobe sctp` does. The core alone needs none.
- If you restart the core, restart the simulated phones too, with `restart phones` or `restart packetrusher` in place of
  `up`. Those of UERANSIM come back by themselves, but keep a data session that the core no longer knows. Those of
  PacketRusher stay stopped.
- The configurations are in [deploy](https://github.com/aruizrab/rusty-core/tree/v0.11.0-rc.1/deploy), and [run.md](run.md#configuration) describes that of the core. The keys
  there are known to everybody, so use them only on your own machine. Ignore the advice of the core to run `chmod 600`,
  because its user in the container could not read them any more.
- The addresses are in the network `10.200.53.0/24`. If you use that already, change it in all of these files.
- With the profile `core`, any container that you start in the network `rusty-core_radio` can attach. With the others,
  only their radios can, because the configuration has a list.

## Radios on other machines

Docker does not forward SCTP without help from the kernel, so give the container the network of the machine. Write a
[configuration](run.md#configuration) with the addresses of the machine and a list of your gNBs, make
[keys](run.md#keys), and put both into a directory `core`:

```sh
docker run --rm --network host --user "$(id -u):$(id -g)" --cap-drop ALL --cap-add NET_RAW \
  --security-opt no-new-privileges --read-only --volume "$PWD/core:/etc/rusty-core:ro" \
  rusty-core run /etc/rusty-core/core.yaml /etc/rusty-core/keys.yaml
```

## Rights

It runs as a normal user, number 65532 unless you choose another, and works with a file system that it cannot change.
The only right that it can use is `NET_RAW`, for [its own SCTP](sctp.md). Docker grants it by default. Without it the
container starts too, simulates, and can still use the SCTP of the kernel for radios.

## Build it yourself

To change Rusty Core, or for what is not in a release yet, build the image in a clone of this repository. It takes some minutes:

```sh
docker build --tag rusty-core .
```

Add `--build` once to `docker compose` after an update of your clone, and if you used the image of a release [with
simulators](#connect-simulators) before. Otherwise it goes on with the image that it has.
