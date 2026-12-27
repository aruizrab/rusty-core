# In a container

The [Dockerfile](../Dockerfile) packs the program into an image of about 15 MB: one static binary, the example
scenarios and nothing else that runs, not even a shell. It needs no kernel module, no device and no preparation of the
machine.

**There is no published image yet** ([#460](https://github.com/aruizrab/rusty-core/issues/460)). Build it yourself, with Docker and a clone of this repository. That takes some
minutes, and the image includes the command [`run`](run.md), which released programs leave out. Read
[what that means](run.md#who-may-attach) before others can reach it.

```sh
docker build --tag rusty-core .
```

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

## Connect simulators

[compose.yaml](../compose.yaml) has two profiles, for Docker Compose on Linux. Ctrl+C ends them. After an update of your clone, add `--build` once.

| Command | Starts |
|---|---|
| `docker compose --profile core up` | The core, which waits for radios at `10.200.53.10` |
| `docker compose --profile ueransim up` | The core at `10.200.53.11`, and a radio with two phones of [UERANSIM](https://github.com/aligungr/UERANSIM), which is built from its source first. One phone uses 5G-AKA and the other EAP-AKA' |

A phone of UERANSIM is a network device in its container. This one pings the simulated host through the core:

```sh
docker compose --profile ueransim exec phones ping -I uesimtun0 198.51.100.1
```

The device `uesimtun0` is there once the log says that a phone has its data session.

- UERANSIM uses the SCTP of the kernel, so this profile needs a kernel that has it. Ubuntu's loads it when a program
  asks. Otherwise `sudo modprobe sctp` does. The core alone needs none.
- The configurations are in [deploy](../deploy), and [run.md](run.md#configuration) describes that of the core. The keys
  there are known to everybody, so use them only on your own machine. Ignore the advice of the core to run `chmod 600`,
  because its user in the container could not read them any more.
- The addresses are in the network `10.200.53.0/24`. If you use that already, change it in all of these files.
- With the profile `core`, any container that you start in the network `rusty-core_radio` can attach. With `ueransim`,
  only the radio of the profile can, because the configuration has a list.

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
