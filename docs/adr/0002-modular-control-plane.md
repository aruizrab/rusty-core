# 2. One control plane process, with functions behind service traits

Date: 2026-12-23. Status: accepted.

## Context

3GPP defines the control plane as many functions that call each other over HTTP/2. Running each as its
own service suits an operator. For one server it adds deployment work, failure modes and latency, and no
phone or radio can see the difference. TS 33.501 also requires every function to
[support mutual TLS](https://itecspec.com/spec/3gpp-33-501-13-1-protection-at-the-network-or-transport-layer),
which means certificates to manage before anything works.

## Decision

Each function is its own library crate. They ship in one binary and call each other through Rust traits
that mirror the 3GPP service operations. An HTTP/2 implementation of the same traits comes in v0.4.0.

## Consequences

- Something useful works much earlier, and installation stays simple.
- Until v0.4.0, no control plane function can be exchanged with another project's, and the project must
  say so.
- The traits may drift from the real interfaces if nobody checks. Reviews compare them with the TS 29.5xx
  operation they claim to mirror.

## Alternatives

- **Separate services from the first day.** Standard, but most early effort would go into plumbing.
- **One binary, never any HTTP interfaces.** Simplest. Ella Core
  [does this](https://docs.ellanetworks.com/core/reference/3gpp_compliance/). It gives up interoperability
  between functions, which researchers in particular need.
