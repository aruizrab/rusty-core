# A core for radios outside

`sim` runs a whole network by itself. For radios and phones outside, such as
[UERANSIM](https://github.com/aligungr/UERANSIM), the core has to run in real time and listen on the network. The
command for that is not there yet ([#191](https://github.com/aruizrab/rusty-core/issues/191)). This page describes
the two files that it will read.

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
n2:
  addresses: [127.0.0.5]     # Where gNBs connect, on SCTP port 38412.
  sctp: auto                 # Or user_space or kernel, see docs/sctp.md.
n3:
  address: 127.0.0.5         # Where gNBs send the packets of phones, on UDP port 2152.
capture:
  interfaces: [n2, n3, n4]   # What to capture, if the run is recorded. Nothing if absent.
  measure_every: 1s          # The length of the intervals for measurements.
```

The values are the defaults, except for the second slice and the interfaces. With them, the core can only be reached
from its own machine. A simulator there usually takes `127.0.0.1` for itself, so the core has another address.

gNBs are told the addresses, so each has to be one that the machine has, and "any address" is not possible. Before you
use one that others can reach, read [what an attacker can do](threat-model.md#the-network-of-the-core).

There is one data network, `internet`. Phones get an IPv4 address there.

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
