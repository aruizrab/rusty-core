# SCTP

Radios connect to the core over SCTP (N2). The core has its own SCTP and can also use that of the Linux kernel. By
default it finds out which one works where it runs. The command that connects radios from
outside is described in [run.md](run.md).

## Which one it uses

The core takes the first that works, and writes to the log which one and why.

| | What it finds | What it uses |
|---|---|---|
| 1 | The kernel's `sctp` module is loaded | The kernel's SCTP. The module would end the connections of any other |
| 2 | The core may open raw sockets | Its own SCTP |
| 3 | The kernel loads the module when asked | The kernel's SCTP |
| 4 | None of these | Nothing. The log says why, and what would help |

The module belongs to the whole machine, so another program can cause it to be loaded at any time. The core notices
within about a second and moves to the kernel's SCTP. All radios lose their connection once and have to connect again.

The choice can also be fixed to one of the two. A core that has to use its own SCTP keeps doing so when the module
appears, and warns in the log that it will not work.

## What each kind of cluster needs

| Pod | Works through |
|---|---|
| Runs as root with default capabilities, Kubernetes `baseline` policy | `NET_RAW`, which containerd grants by default |
| Asks for `NET_RAW` explicitly | Not allowed by `baseline` or `restricted` |
| Runs as a normal user | `NET_RAW` granted **and** set on the program file |
| `restricted` policy | Only the kernel's SCTP: the module has to be loaded on the node, or the node has to load it when a pod asks |

Where the node has no SCTP **and** the cluster forbids `NET_RAW`, outside radios cannot connect. Simulated radios
always work.

For a normal user, the program file needs the capability as `cap_net_raw+p`:

```sh
sudo setcap cap_net_raw+p "$(readlink -f ~/.local/bin/rusty-core)" # Where the install script puts it.
```

Everybody who may start this file can then speak SCTP with it, also from the address of your core. If others use the
machine, let only yourself start it, with `chmod 700` for the same file.

The [container image](container.md) already has the capability.

The core puts it into effect itself, and only while it opens the sockets. (As root, it is always in effect.) With the more common `+ep`, the container does
not start at all where `NET_RAW` is not granted. This also works with `allowPrivilegeEscalation: false`, but only if
the runtime starts the program directly: that setting makes Linux ignore the file's capability when a shell or
wrapper starts it.

The rows of this table were tried in pods on containerd 2.3 with a prototype. The program itself is tested in a
virtual machine, as a normal user with and without `NET_RAW`. On every pull request, UERANSIM and PacketRusher connect to
both kinds of SCTP: to that of the kernel, which they share with the core, and to the core's own, which then runs on a
kernel without SCTP. To repeat the second on a machine with KVM:

```sh
COMPOSE_FILE=compose.yaml:deploy/core-in-vm/compose.yaml scripts/check-simulators.sh
```

## Addresses

SCTP tells each peer all addresses of the other side, and goes on over another one when one fails. So the core needs
its addresses one by one, and "any address" is not possible.

With the kernel's SCTP and `net.sctp.addip_enable=1`, which is off by default, a radio can ask to be reached first at
another address than the one it connects from. The core does not know yet whether that address belongs to the radio, so
it refuses the connection, and the log says so. Otherwise a stranger could name an address from the
[list of allowed gNBs](run.md#who-may-attach).
