# Roadmap

This file explains where Rusty Core is going and why. It does not track progress: the
[milestones](https://github.com/aruizrab/rusty-core/milestones) and
[issues](https://github.com/aruizrab/rusty-core/issues) do, and they win if they disagree with this file.

## Who it is for

> **Assumption, open to correction.** The first users are people running a small private 5G network:
> first in a lab with simulators, then at one site with real radios and phones.

Version 1.0 means that one person can install Rusty Core on one Linux server, connect a standard 5G
radio (gNB), add SIM cards, and give phones a working and reasonably secure IP connection.

It does not mean a telecom operator can run it. Operators need redundancy, roaming, charging, lawful
interception and formal security assurance, and none of those are planned.

## Why build another core

Mature open source cores exist, and today they are the better choice for almost everyone:

| Project | Language | License | Notes |
|---|---|---|---|
| [Open5GS](https://github.com/open5gs/open5gs) | C | AGPL-3.0 | 4G and 5G |
| [free5GC](https://github.com/free5gc/free5gc) | Go | Apache-2.0 | 5G, one process per function |
| [Ella Core](https://github.com/ellanetworks/core) | Go | BUSL-1.1 | 4G and 5G in one binary; production use needs a license |
| [NextGCore](https://github.com/NextgCoreLab/nextgcore) | Rust | AGPL-3.0 | 4G and 5G; tested with its own simulator |

Rusty Core aims for a combination none of these four offers: permissively licensed, memory safe
without a garbage collector, and simple to run as one binary. Being written in Rust is not enough by
itself. Researchers keep finding crashes that an attacker can trigger
[before authentication](https://arxiv.org/html/2608.30112v1) in established cores. Safe Rust prevents
memory corruption, but it does not prevent panics, unbounded allocation or logic errors, so robustness
against hostile input is a requirement from the first parser.

## Milestones

Each milestone ends in something that can be demonstrated. There are no dates, because there is no
track record yet to base them on.

| Milestone | Done when |
|---|---|
| **v0.1.0: A simulated phone registers** | An unmodified third-party simulator completes registration with 5G-AKA and encrypted signaling, in CI |
| **v0.2.0: A simulated phone gets data** | The same simulator opens an IPv4 session and passes traffic to an external network, in CI |
| **v0.3.0: A real phone stays connected** | A commercial phone on a real gNB browses, goes idle, is paged, and moves between two cells |
| **v0.4.0: Standard interfaces between functions** | Functions can run as separate processes over the 3GPP HTTP/2 interfaces with mutual TLS, and one is exchanged with another project's |
| **v0.5.0: A fast user plane with QoS** | Packets are forwarded in the kernel with eBPF, rate limits are enforced, and results are published with the method to reproduce them |
| **v1.0.0: Ready for a small private network** | Upgrade, backup, a long soak test, security test cases and operator documentation are all in place |

Only the next two milestones are split into detailed issues. Each later one has a single tracking
issue that is broken down when its turn comes, because a detailed plan made now would be a guess.

## Not planned before 1.0

4G and interworking with it, roaming, voice (IMS), SMS, non-3GPP access such as Wi-Fi, charging, lawful
interception, network analytics, high availability across servers, and any 6G work.

## What is hard

- **Breadth.** The specifications are huge and even a minimal core touches about a dozen of them. Scope
  discipline matters more than speed.
- **Real phones.** Simulators are forgiving and phones are not. v0.3.0 also needs things software cannot
  provide: a software-defined radio, programmable test SIMs, a 5G standalone phone, and either
  shielding or the legal right to transmit.
- **Full algorithm compliance costs money.** The AMF
  [must support](https://itecspec.com/spec/3gpp-33-501-5-security-requirements-and-features) 128-NEA1 and
  128-NIA1, which are built on SNOW 3G. The GSMA asks implementers of the underlying algorithms to
  [sign an undertaking, with a EUR 4,000 fee for non-members](https://www.gsma.com/solutions-and-impact/technologies/security/security-algorithms/).
  Until that is resolved, only the AES-based algorithms are implemented, and the project must not claim
  full compliance with TS 33.501.
- **There is no "3GPP certified" label to earn cheaply.** The closest thing is GSMA NESAS, which
  [audits the vendor and evaluates the product](https://www.3gpp.org/technologies/scas-cert). The public
  test cases can still be used, and that is the plan.
- **Production readiness for a solo project is a claim to earn.** Version 1.0 will state what was tested
  and on what hardware, and nothing beyond that.
