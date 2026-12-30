# A core for radios outside

`sim` runs a whole network by itself. `run` runs only the core, in real time and with real sockets, for radios and phones
outside. [UERANSIM](https://github.com/aligungr/UERANSIM) and
[PacketRusher](https://github.com/HewlettPackard/PacketRusher) use it on every pull request.

It needs Linux, and [a released program](../README.md#download-and-verify) after v0.2.0 or one that you built. **It is made for
experiments, not for a production network.** Nothing on the way to the radios is encrypted, so keep it on your own
machine or in a network that only you use, or read [who may attach](#who-may-attach) first.

```sh
sudo setcap cap_net_raw+p rusty-core    # Not needed as root, or if the kernel has SCTP. See docs/sctp.md.
./rusty-core run core.yaml keys.yaml runs/first
```

It also runs [in a container](container.md), where one command starts it with either of the two.

It reads a [configuration](#configuration) and a file with [keys](#keys), prints what happens as `sim` does, and goes on
until it is interrupted with Ctrl+C or gets the signal TERM. With a directory at the end, it also
[records the run](datasets.md) there. A second Ctrl+C ends it at once, and then the recording is not complete.

A recording also ends when its files have 10 GiB, or the `size_limit_mib` in the configuration. It is complete then, up to
20 MiB larger because some of it is written only at the end, and the core goes on and says so. So does
[`reached_limit`](datasets.md#runs-with-limits) in its manifest.

If the machine has more than one processor, a thread of its own writes the recording, so the core slows down much
less. [How much](performance.md#recording-in-real-time) depends on the traffic and on what is recorded. Up to about
60 MiB of events can wait for the thread, for example while the disk is busy. If more come, `allow_gaps` in the
configuration decides:

- `false`: the core waits, so the recording is complete, but phones notice the wait.
- `true`: the core goes on, and events are missing in the recording. The program says so once, and
  [`missing`](datasets.md#repeat-a-run) in the manifest says which. Measurements are never missing. The core still waits
  if what it prints goes to a file on a disk that is busy.

With one processor, or if the system does not let the program start this thread, the core records by itself. Then it
always waits. Its sockets need threads too, and without those it does not start.

The program prints at most 100 lines in a second about each function of the core, 100 about the sockets of each
interface, 100 about what all gNBs send on N2 and 100 about all who send packets on N3. So a flood on N3 does not hide
what gNBs do. After the second, or when the program ends, a line says how many more there would have been. A recording
has all of them. If you keep what it prints in a file or a
journal, limit the size there, because it goes on as long as the core.

- A line that begins with `n2`, `n3` or `n6` is about the connections themselves, for example which [SCTP](sctp.md) it uses.
- Each connection of a gNB has a name of its own, such as `connection-2`. A gNB that comes back gets another one.
- Senders of packets of phones are shown by their address, because nothing in such a packet says which gNB it is.
- Phones reach only a simulated host, `198.51.100.1`, which answers pings, unless you open
  [real networks](#real-networks).

## Configuration

```yaml
format: 1
network:
  plmn: 999-70
  slices: [1]
```

This is enough for radios on the same machine. Everything else can be left out:

```yaml
format: 1
network:
  plmn: 999-70               # Mobile country code and network code.
  slices: [1, 2-0000FF]      # Type, and a differentiator if there is one. 1 to 16 slices.
  ciphering: nea2            # Encryption of the signaling of phones, or nea0 for none.
  user_traffic: {integrity: required, ciphering: required} # What gNBs do with the packets of phones, see below.
  periodic_update: 1h        # How often sleeping phones say that they are there, see docs/scenarios.md.
n2:
  addresses: [127.0.0.5]     # Where gNBs connect, on SCTP port 38412.
  sctp: auto                 # Or user_space or kernel, see docs/sctp.md.
  limits:                    # What strangers can use up.
    gnbs: 256                # Connected gNBs. There are never more than 1024 connections.
    new_phones: 10000        # Connected phones that did not prove yet who they are.
    new_phones_at_gnb: 1000  # The same at each gNB.
n3:
  address: 127.0.0.5         # Where gNBs send the packets of phones, on UDP port 2152.
n6:
  access: sockets            # Phones reach real networks. By default simulated, and they do not.
  allow: [192.168.1.0/24]    # What they reach there besides public addresses.
gnbs:                        # Who may attach. Every gNB if absent.
  - id: 000001/24            # The number in hexadecimal, and its size in bits.
    addresses: [127.0.0.1]   # Those that it has on N2 and N3.
protected_links: false       # Something protects N2 and N3 on the way to other machines, so do not warn.
metrics:                     # Prometheus can ask for measurements. Not at all if absent.
  address: 127.0.0.5         # Where it asks.
  port: 9464
capture:
  interfaces: [n2, n3, n4]   # What to capture, if the run is recorded. Nothing if absent.
  tables: [parquet]          # The formats of the events, if the run is recorded: `parquet`, `jsonl` or both.
  measure_every: 1s          # The length of the intervals for measurements, also those for Prometheus.
  real_identities: false     # Record who the phones are, and not others in their place.
  user_packets: false        # Record what the phones send and receive, and not zeros.
  size_limit_mib: 10240      # The recording ends when its files have this size.
  allow_gaps: false          # If recording is too slow, leave out events, and do not let the core wait.
```

The values are the defaults, except for the second slice, `n6`, the gNBs, `metrics` and the interfaces. With them, the core can only be reached
from its own machine. A simulator there usually takes `127.0.0.1` for itself, so the core has another address.

gNBs are told the addresses, so each has to be one that the machine has, and "any address" is not possible. Before you
use one that others can reach, read [who may attach](#who-may-attach).

There is one data network, `internet`. Phones get an IPv4 address there.

The core tells gNBs to encrypt what phones send and receive over the radio, and to protect it against changes
([the values](scenarios.md#protection-of-packets)). With `required`, a gNB that cannot do that refuses the data session. So a
phone never does without protection. If a gNB cannot protect the integrity of packets, or a phone only up to 64 kbit/s
(TS 24.501 §9.11.4.7), choose `integrity: preferred` or `not_needed`. The core believes what a gNB says about it, and between gNB and core, packets
[need other protection](#links-to-other-machines).

The core tells the phone and its gNB that each data session may receive 100 Mbit/s and send 50 Mbit/s, and tells the gNB
that all those of a phone together may use 1 Gbit/s each way. It does not enforce that itself, but a gNB or phone may.

## Real networks

With `access: sockets` under `n6`, phones reach real networks through ordinary sockets of the program. It needs no
rights for that ([ADR 16](adr/0016-real-networks.md)). To the hosts there, all comes from the machine of the core.
If you may change the network of the machine, a [TUN device](#a-tun-device) carries more.

**Phones reach only public addresses.** Closed are private networks, the machine itself with all of its addresses, the
addresses where clouds and clusters tell their machines secrets, such as `169.254.169.254`, and all other special ranges
(IETF RFC 6890 §2.2.2). To open more, list addresses or ranges under `allow`. When the program starts, it warns that
phones can reach real networks, and names these entries:

- A range opens only what it is about: `192.168.1.0/24` opens that network, but `0.0.0.0/0` opens nothing more.
- An address of the machine itself has to be there on its own, such as `192.168.1.5`, also if its network is open.
  So `127.0.0.0/8` opens nothing. With the setting `net.ipv4.ip_nonlocal_bind` of Linux, the program cannot tell which
  ones these are. Then every address needs an entry of its own.
- The addresses under [`gnbs`](#who-may-attach) need such an entry too. The UDP port 2152, where gNBs take packets for
  phones, is closed at every address, because a gNB could take what a phone sends there for a packet of the core. If you
  open the network of your gNBs, list them.
- The program cannot know which public addresses lead to your own services, for example through your router. Protect
  those as from any stranger.

What works and what does not:

| Traffic | Sockets | TUN device |
|---|---|---|
| Ping | If Linux lets the program send them. If not, the program says so at the start | Yes |
| UDP, for example DNS | Yes, but hosts cannot write first, and answers of more than 65,463 octets get lost | Yes |
| TCP | Yes, but hosts cannot connect to phones | Yes |
| Everything else in IPv4, packets in fragments | No | Yes, but no packets with IPv4 options |
| IPv6 | No | No |

A phone does not hear that an address is closed. It only gets no answer. With sockets, the same happens if a host cannot
be reached by a ping or UDP ([#393](https://github.com/aruizrab/rusty-core/issues/393)). With TCP, the phone hears that the
connection was refused. The program says once a second how many packets
it refused.

With sockets, a phone can have 64 conversations at once, in all of its data sessions together, and all phones 512. For one more, it gives
up the one in which it was silent for longest. If all phones together have too many, one of those with the most does. A conversation also ends when the phone sends nothing for five minutes, for pings one minute, and for TCP two hours and four
minutes. A phone does not hear of it until it sends something in a connection that ended this way.

With sockets, a TCP connection of a phone consists of two: the core answers the phone in the name of the host, and has a
connection of its own to that host. The phone is only connected once the host has answered. But the host gets a little later
what the phone knows to have arrived, and it does not see how the TCP of the phone behaves. To test that, use a TUN device. Up to
128 KiB wait in the core for each direction, so with all 512 connections full they take 128 MiB of memory.

[How fast it is](performance.md#packets-of-phones-in-real-networks), and which setting of Linux it needs for that, is on another page.

Sockets carry pings only if Linux lets normal users send them. That is a setting, with the lowest and the highest number of their group. Docker
usually opens it for its containers. Elsewhere, for example for everybody:

```sh
sudo sysctl net.ipv4.ping_group_range="0 2147483647"
```

### A TUN device

With `access: tun`, packets of phones go to the kernel of the machine as they are, and it forwards them. The program still
needs no rights, but somebody who has them prepares the machine once after each start. For a device `rusty0` and the user
that runs the program:

```sh
sudo ip tuntap add rusty0 mode tun user "$USER"
sudo ip link set rusty0 up
sudo ip route add 10.0.0.0/9 dev rusty0       # The addresses that phones get.
sudo sysctl net.ipv4.ip_forward=1
# Hosts see the address of the machine, because they do not know those of phones.
sudo nft add table ip rusty0
sudo nft 'add chain ip rusty0 nat { type nat hook postrouting priority srcnat; }'
sudo nft 'add rule ip rusty0 nat iifname "rusty0" masquerade'
```

Then configure `n6: {access: tun, device: rusty0}`. `sudo ip link delete rusty0` and `sudo nft delete table ip rusty0`
undo that, except for `ip_forward`. If nothing else on the machine needs it, such as Docker or a VPN, turn it off with
`sudo sysctl net.ipv4.ip_forward=0`.

- **The same addresses are closed** as with sockets, and `allow` opens them. The program checks each packet of a phone
  before the kernel gets it.
- Hosts that reach the machine can now write to phones first, if they send packets for `10.0.0.0/9` to it. Answers of
  phones go only to open addresses. The program lets in what the kernel hands to it, so only a firewall can restrict that.
- With `ip_forward`, the machine also forwards what others send through it. A firewall with a policy to drop forwarded
  packets, as Docker sets it, needs a rule for the device.
- If your own network has addresses in `10.0.0.0/9`, the route takes them away from the machine. Use a container or
  another network namespace then.
- Phones can write to each other through the kernel if `allow` opens their addresses, for example with `10.0.0.0/8`.
- There is no limit on conversations. With `masquerade`, the kernel remembers each of them, and has one limit for those of
  all phones and of the machine itself (`net.netfilter.nf_conntrack_max`). So a phone that opens very many can disturb
  the others and the machine.
- The kernel remembers conversations also after the program ends. When it starts again, the first phones get the first
  addresses again, so a late answer can reach another phone than the one that asked. `sudo conntrack -F`, from
  conntrack-tools, forgets all conversations, also those of others that this machine forwards.
- If somebody deletes the device, the program says so, and uses the next one with that name.

## Who may attach

**N2 and N3 are not encrypted, and nothing in them proves who a gNB is.** 3GPP asks for IPsec on both, unless the place
is physically secure (TS 33.501 §9.2, §9.3). Usual simulators do not have it, and neither does the core itself. So
unless you [protect the links](#links-to-other-machines), whoever reaches the ports can be a gNB, gets the keys with
which it talks to its phones, and reads what they send. Whoever can only listen reads that too.

What the core does about it:

- By default, only its own machine reaches it. If others can, it warns that the links are open, and also if there is no
  list of gNBs.
- With a list, it ends connections and drops packets from other addresses, and refuses gNBs of other networks or with
  other identities. The addresses are those that the core sees. A gNB also tells the core its address for N3, which has
  to be the same, so a router between them must not change addresses. The core does not check which gNB on the list has
  which address.
- An identity belongs to the first connection that uses it, so that nobody can take the phones of a gNB away. A second
  one is refused and told to try again after 10 seconds. If a gNB loses its connection without a word, for example with
  its power, the core notices after 15 seconds to two minutes, and lets it in again then. That is the shortest with the
  SCTP of the kernel, or while a message waits for its confirmation. A network that fails for longer ends the connection
  too.
- Packets of a phone count only if they come from the address of its gNB, or of the one that it is about to move to.
  The core learns that address a moment after the first packets of a new data session. They wait for up to a second, at
  most 32 for each phone and 1024 in total.

- It keeps a limited number of phones that did not prove yet who they are. Beyond that, it tells the gNB to let new ones
  go, and forgets them at once. They try again later. Phones that it knows can still come back.

A list keeps mistakes out, but not an attacker who can forge an address or listen on the way. If gNBs are on other
machines, protect the links too.

### Links to other machines

3GPP protects N2 and N3 with IPsec: ESP in tunnel mode, and IKEv2 with certificates (TS 33.501 §9.1.2). Another program at
the edge of the core may do that, so [strongSwan](https://docs.strongswan.org/) does it here. The core and the gNB notice
nothing and keep their addresses. The files are in
[deploy/ipsec](https://github.com/aruizrab/rusty-core/tree/main/deploy/ipsec). For every pull request, UERANSIM connects
through them to the core, and `scripts/check-ipsec.sh` checks that nothing between the two goes unencrypted and that a
machine without a certificate gets no answer. That happens in containers. The steps for machines of your own, here with
Ubuntu 24.04, use the same files, but nobody tried them on real machines yet.

In these files, the core has the address `10.200.53.11` and the gNB `10.200.53.20`. Put yours in their place.

1. On a machine that is neither of the two, make the certificates. This needs `openssl` 3.

   ```sh
   deploy/ipsec/certificates links 10.200.53.11 10.200.53.20
   ```

   Copy what is in `links/10.200.53.11` to `/etc/swanctl` on the machine of the core, and what is in
   `links/10.200.53.20` to that of the gNB. Whoever has `links/authority.key` can become a gNB, so keep it away from
   both.
2. On both, install the packages:

   ```sh
   sudo apt install charon-systemd libstrongswan-standard-plugins nftables
   ```

3. Copy `core.conf` to `/etc/swanctl/swanctl.conf` on the machine of the core, and `radio.conf` to the same place on that of
   the gNB. On both, copy `strongswan.conf` to `/etc/strongswan.d/radio-links.conf`, `firewall.nft` to
   `/etc/radio-links.nft` and `radio-links.service` to `/etc/systemd/system`. Copy `nftables.conf` to
   `/etc/systemd/system/nftables.service.d/radio-links.conf`, so that Ubuntu's own firewall keeps these rules.
4. On both, start it, now and with the machine:

   ```sh
   sudo systemctl daemon-reload
   sudo systemctl enable --now radio-links strongswan
   sudo systemctl restart strongswan
   ```

Then set `protected_links: true` in the configuration of the core, so that it does not warn at every start. It cannot
check that itself. The same setting fits links that need no IPsec, because the place is physically secure. Start the
core and the gNB. `sudo swanctl --list-sas` shows the connection as soon as strongSwan runs on both, or at the latest
once the gNB sent something, and `sudo nft list table inet radio_links` how many packets the firewall dropped.

- **The firewall is not optional.** It drops everything for N2 and N3 that is not in IPsec. Without it, other machines
  still reach the core without a certificate, and the two talk unencrypted if strongSwan does not run. It adds its own
  rules and changes no others. But whatever deletes all rules, such as `nft flush ruleset` or loading Ubuntu's
  `/etc/nftables.conf` by hand, deletes these too. Then `sudo systemctl restart radio-links` brings them back, and `sudo nft
  list table inet radio_links` shows whether they are there.
- The firewall sees only what the machine itself sends and receives, not what it passes on. So a core or gNB in a
  container has to use the network of the machine, with `--network host`.
- If strongSwan or one of the machines crashes, the link comes back by itself, seconds after strongSwan runs there again.
  The gNB then has to connect to the core again, if that restarted too.
- For another gNB, make its certificate with the same command and directory, and add a second connection with its address
  to `core.conf`.
- A certificate is valid for a year. For a new one, run the command again, copy the files to that machine as in step 1,
  and run `sudo systemctl restart strongswan` there. That interrupts the link for a moment. With `reload`, a gNB keeps
  the old one for a connection that is there. The two check each other's every day.
- To shut a gNB out, take its connection out of `core.conf` and restart strongSwan. There are no lists of revoked
  certificates, which TS 33.310 §6.1.3 wants. If you need them, use an authority of your own.
- Between the two, nothing may change addresses, such as a router with NAT.
- 3GPP also wants DTLS on N2, in addition to IPsec (TS 33.501 §9.2). The core does not have it yet, and
  [ADR 25](adr/0025-protected-links.md) says why. If your radio needs it, say so in
  [#1034](https://github.com/aruizrab/rusty-core/issues/1034).

## Prometheus

With `metrics` in the configuration, Prometheus can ask the running core for its [measurements](datasets.md#measurements).
`metrics: {}` is enough on the same machine. They have the names, labels and values that a recording has. In the
configuration of Prometheus:

```yaml
scrape_configs:
  - job_name: rusty-core
    scrape_interval: 1s # The same as `measure_every`.
    static_configs:
      - targets: ["127.0.0.5:9464"]
```

- It gets the values of the last interval that ended. If it asks less often than `measure_every`, it misses what the
  others had, except in the totals, whose names end in `_total`. So give both the same length, for example 15 seconds.
- Until the first interval ends, there is nothing. A mean or longest time is missing if nothing was timed in the interval.
- Totals start at 0 with the core.

**Whoever reaches the port can read the measurements**, without a password or encryption. They say how many phones and
sessions there are, by slice, and how much traffic, but not who the phones are. By default only the same machine reaches
it. To open it to others, name an address of the machine that they reach, or `0.0.0.0` for all, and let a firewall or a
tunnel of your own decide who gets there. The core then warns when it starts. At most 16 can ask at the same time.

## What a recording says about people

If the phones belong to real people, a recording is personal data. By default it leaves out their permanent identities and
their packets, so that it can be given to others with less risk. `real_identities` and `user_packets` under `capture` record
both, which is useful with simulated phones. The program says at the start what the recording will show.

Only the user that runs the program, and administrators, can open the directory. `chmod 755` on it lets others read it too.

| What | In a recording |
|---|---|
| Permanent identity (SUPI), also in a SUCI without protection | Another number of the same home network, which stays the same in all files of the run. Subscribers in the key file get numbers in the order in which they first appear. All others share one |
| Numbers of devices (IMEI, IMEISV and others) that are for the AMF | Zeros, unless they are encrypted |
| Packets of phones on N3 and N6 | Zeros of the same length |
| Text messages, and other messages that are for neither the AMF nor the SMF | Zeros, unless they are encrypted |
| Keys | [Never](datasets.md#events) |

The code that protects a message fits only what was really sent, so it is wrong in a message whose identity was replaced.

**This does not make a recording anonymous.** It still has:

- What a phone encrypted, as it was sent. The private key of the home network reveals the identity in a SUCI. K and OPc
  of a subscriber reveal the signaling of its phone, which can repeat the identity and hold numbers of the device. So
  keep these keys to yourself.
- Temporary identities, and the cells and tracking areas where a phone was at which time. Who knows when and where
  somebody was can find them.
- The address that a phone gets, how much it sends and when, and the tunnels that carry it.
- What a phone writes to its data network when it opens a session, which can include a user name, a password and the
  address of a device. The tables have this without encryption.
- Names and addresses of the gNBs, and a copy of the configuration with its comments.

What the program prints does not show permanent identities.

## Keys

The keys are in a file of their own, so that the configuration can be shown and recorded:

```yaml
format: 1
home_network:                # Reveals the identities that phones conceal. Can be left out.
  - id: 1                    # 1 to 255. The SIM has the same number,
    profile: a               # the same profile, a or b,
    private_key: ...         # and the public key that belongs to this one. 64 hexadecimal digits.
subscribers:
  - supi: imsi-999700000000001
    k: ...                   # 32 hexadecimal digits, as in the SIM.
    opc: ...                 # The same. OPc, not OP.
    authentication: 5g_aka   # Or eap_aka_prime. 5g_aka if absent.
    slices: [1]              # Some of the network. All if absent. The lowest is the default.
```

- **Protect this file.** Whoever reads it can be any of these subscribers. Only the user that runs the core should be
  able to: `chmod 600 keys.yaml`.
- Make keys with `openssl rand -hex 16`, and never use those from the documentation of a simulator on a network that
  others can reach. Everybody knows them.
- There is no way to get keys from a seed here, as `sim` does. Anyone who guesses the seed would have them.
- An error in this file only says where it is and what belongs there, not what it found, because that could be a key.
- The core does not remember the sequence numbers of a SIM when it ends. The next time, a SIM may refuse the first
  challenge and say how far it is. The core then goes on from there (TS 33.501 §6.1.3.3.2), so it only takes longer.
