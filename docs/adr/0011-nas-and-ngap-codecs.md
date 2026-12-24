# 11. Use the oxirush codecs for NAS and NGAP, behind our own types

Date: 2026-12-23. Status: accepted.

## Context

NGAP (TS 38.413) is ASN.1 in aligned PER. NAS (TS 24.501) has its own format. A mistake in either makes
every dataset wrong while our own functions still agree with each other. The codec must also survive
hostile input, always write the same bytes for the same value, and keep to Release 17 unless a profile says
otherwise. It must build for wasm without the standard library, as ADR 6 proposes
([#62](https://github.com/aruizrab/rusty-core/pull/62), not merged when this was written).

We tested the candidates instead of comparing their descriptions. The method, scripts and full numbers
are in [issue 8](https://github.com/aruizrab/rusty-core/issues/8).

## Decision

- **NAS:** use `oxirush-nas` 0.8.0 without its default features.
- **NGAP:** use `oxirush-aper` 0.4.0, the aligned PER encoder underneath `oxirush-ngap`, and write the
  definitions of the messages we need on top of it. `oxirush-ngap` 0.8.0 itself needs the standard library.
  It stays a test dependency, and our messages are compared with it both ways. We must write the same bytes.
  And what it accepts, such as captured PDUs and generated Release 18 ones, we must accept too, with the
  same values in the fields we define.
- **One crate of ours wraps them.** No other crate names a codec type. This keeps the choice reversible.
- **Versions are pinned exactly, and an upgrade is a change of output.** It must pass the byte comparisons,
  and the changelog says if any byte moved.
- **The product does not use the crates' JSON trees.** Rebuilding a NAS message from its tree changed 9 of 83
  captured messages. In four, an element lost its last octet, which was zero. In five, the session bit rate
  came back in another unit: the same rate in different bytes. The normal encoder kept every byte.

Writing definitions by hand suits the dozen or so messages of registration. It scales badly to all of NGAP.
Three added lines were enough to build `oxirush-ngap` without the standard library. If its author adopts
such a change, we should reconsider using it directly before adding many more messages
([#101](https://github.com/aruizrab/rusty-core/issues/101)).

## What the tests showed

These runs used the complete `oxirush-ngap`. They support the encoder and decoder underneath it,
which we use. They say nothing about the definitions we write, neither their bytes nor how they take hostile
input. That is why the comparison above and a fuzz target of our own are required.

| | oxirush | rasn 0.30 with rasn-compiler 0.16 | hampi (`asn1-codecs`, `asn1-compiler` 0.7.2) |
|---|---|---|---|
| Protocols | NAS and NGAP | NGAP only | NGAP only |
| 3,716 generated Release 17 PDUs, decoded and encoded again | all identical | 3,711 identical | 3,384 identical, 227 wrong, 105 rejected |
| 3,726 generated Release 18 PDUs | all identical | not run | not run |
| 165 captured NGAP PDUs | all identical | all identical | all identical |
| Panics on 300,000 damaged PDUs | 0 | 0 | 0 |

- The generated PDUs were made by `pycrate`, an unrelated Python implementation, from the ASN.1. They
  cover 118 of the 120 Release 17 message types and 129 of the 131 Release 18 ones, with random contents.
- The captured messages come from Open5GS, free5GC and PacketRusher, but they are the test files of the
  oxirush crates. Their author already tests against them, so they weigh less than the generated ones.
- **We did not check Release 19 independently.** The definitions that `pycrate` ships stop at Release 18.
  This has to happen before we offer a Release 19 profile
  ([#92](https://github.com/aruizrab/rusty-core/issues/92)).
- The five `rasn` differences are one bug: `rasn-compiler` turns the range `1..30|40|50|…|181` into
  `1..181`. It only affects values that Release 17 does not define.
- **NAS has less evidence than NGAP.** 83 captured messages and 86 of 100 byte strings from free5GC's
  tests came back identical. The other 14 were rejected: ten are cut short or invalid on purpose, and four
  carry an identity discussed under Consequences. We had no independent generator for NAS.
- **Hostile input:** 71 million damaged messages in total, no panic. The most memory one message needed in
  these runs was 13 KB for NGAP and 3 KB for NAS, without trees. That is what we saw, not a limit.
- **wasm:** the wasm and native builds gave the same output for all 7,967 test messages, errors included:
  those above, 72 from free5GC's NGAP tests and 105 from the NAS crate's. This used the target with the
  standard library. `oxirush-nas` and `oxirush-aper` also build for `wasm32v1-none`, which has none.
- The crates forbid or deny `unsafe`. They bring in two others, `oxirush-utils` and `pastey`. All have
  licenses we allow.

## Keeping to Release 17

`oxirush-nas` knows Release 19, and two of its details follow Release 20. It encodes newer elements without
complaint, and so does `oxirush-ngap`. The guarantee therefore has to come from us:

1. **Our own types hold only what the profile allows.** Until there is a second profile, they contain
   Release 17 fields and nothing else, so newer content cannot be expressed. Later fields will carry their
   release, and building one outside the profile will be an error.
2. **A check of the encoded top-level elements is left out for now.** It would compare them with a table per
   message and release, written by hand from the specification. While our types hold only Release 17, it
   repeats layer 1. A second profile needs it, and then it is not enough alone: of 863 generated PDUs with
   Release 18 content, it caught 648. The other 215 had it nested.
3. **CI reads our output with Wireshark 4.2**, which knows TS 38.413 V17.5.0 and TS 24.501 V17.11.0. This is a
   safety net, and it matters most for NAS, where the crate can write newer elements. Wireshark does not
   report newer content as malformed, so the check has to look for other signs:
   - **NAS:** a newer element gives the expert note "Extraneous Data, dissector bug or later version spec".
     We saw it for all four newer elements we added to a Registration Request, and for none of the 83
     captured messages. The check fails on any expert note. Newer bits and values inside an older element
     may give no note at all; only layer 1 stops those.
   - **NGAP:** newer content shows up as `Unknown (` in the text. That caught 836 of the 863 PDUs, where
     "malformed" caught 110. But it also appeared in 1,069 of the 2,863 PDUs without newer content, for
     example for a PLMN that Wireshark has no name for. So the check looks at element identifiers,
     procedures and enumerated values, and leaves out PLMN names and identifiers quoted in criticality
     diagnostics.

## 3GPP's files are not redistributed here

3GPP [says](https://www.3gpp.org/about-3gpp/3gpp-faqs) that code in its specifications, ASN.1 included,
may be used to build products without permission, but that copies of it, even lightly modified, may not be
passed on without permission. The OpenAPI files carry an "All rights reserved" notice, for example in
[TS 29.550](https://www.etsi.org/deliver/etsi_ts/129500_129599/129550/18.02.00_60/ts_129550v180200p.pdf).
So neither the ASN.1 nor the OpenAPI files are committed. Tools that need them get them when they run.
This is our reading, not legal advice.

The source of `oxirush-ngap` quotes ASN.1 definitions in about 1,350 comments. Depending on it copies
nothing into this repository. Vendoring it would, so those comments must be removed first. For the same
reason our own definitions cite the clause and do not paste the ASN.1.

## Consequences

- We write no encoder, but we do write NGAP definitions, and each one is a chance to misread the
  specification.
- **One person maintains the crates**, and the interface broke in nearly every release this autumn. We
  stay on these versions until there is a reason to move. The code is Apache-2.0, so we can fork it.
- NAS has no ready replacement, only a fork. For NGAP, `rasn` works today with the standard library.
- `oxirush-aper` sets no size limit on a message. Our crate must, and our own decoders must not reserve memory
  for a count before checking it against the bytes that are left.
- The NAS decoder is strict. It rejects an identity whose routing indicator is written `0f ff`, as in four
  of free5GC's test messages, although Wireshark reads it. The crate's lenient mode accepts it. The wrapper
  must decide when to use that, or some phones may be refused.

## Alternatives

- **`oxirush-ngap` in the product.** Complete and the best tested, but it breaks ADR 6. A patched copy
  would mean maintaining 66,000 generated lines.
- **Generate NGAP with `rasn`.** The best fallback. It would still leave NAS open. Its typed access to
  information elements did not compile with the current runtime, so we would write that layer. Its
  runtime builds without the standard library but brings in 36 crates, `getrandom` among them, which ADR 6
  would have us review.
- **hampi.** It wrote wrong bytes for valid input.
- **Write our own encoder.** It would have to earn the evidence above from nothing.
