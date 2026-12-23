# 11. Use the oxirush crates for NAS and NGAP, behind our own types

Date: 2026-12-23. Status: accepted.

## Context

NGAP (TS 38.413) is ASN.1 in aligned PER. NAS (TS 24.501) has its own format. A mistake in either makes
every dataset wrong while our own functions still agree with each other. The codec must also survive
hostile input, compile to wasm, always write the same bytes for the same value, and keep to Release 17
unless a profile says otherwise.

We tested the candidates instead of comparing their descriptions. The method, scripts and full numbers
are in [issue 8](https://github.com/aruizrab/rusty-core/issues/8).

## Decision

Use `oxirush-nas` and `oxirush-ngap`, pinned to exactly 0.8.0.

1. **One crate of ours wraps both.** No other crate names a codec type. This is what makes the choice
   reversible.
2. **Default features off for NAS, no JSON trees in the product.** Rebuilding a NAS message from its tree
   dropped a trailing zero octet in 9 of 83 captured messages. The normal encoder kept every byte.
3. **An upgrade is a change of output.** Bytes are part of what we promise, so an upgrade must pass the
   byte comparisons and says in the changelog if any byte moved.
4. **We keep Release 17 ourselves**, as described below. The crates do not.

## What the tests showed

| | oxirush 0.8.0 | rasn 0.30 with rasn-compiler 0.16 | hampi 0.7.2 |
|---|---|---|---|
| Protocols | NAS and NGAP | NGAP only | NGAP only |
| 3,716 generated Release 17 PDUs, decoded and encoded again | all identical | 3,711 identical | 3,384 identical, 227 wrong, 105 rejected |
| 3,726 generated Release 19 PDUs | all identical | not run | not run |
| 165 NGAP PDUs captured from other implementations | all identical | all identical | all identical |
| Panics on 300,000 damaged PDUs | 0 | 0 | 0 |
| Work left to us | Wrapper | Wrapper, and choosing the type of each information element | The same as oxirush, plus fixing the encoder |

- The generated PDUs were made by `pycrate`, an unrelated Python implementation, from the ASN.1. They
  cover 118 of the 120 V17 message types and 129 of the 131 V19 ones, with random contents.
- The five `rasn` differences are one bug: `rasn-compiler` turns the range `1..30|40|50|…|181` into
  `1..181`. It only affects values that Release 17 does not define.
- **NAS has less evidence than NGAP.** 83 captured messages and 86 of 100 byte strings from free5GC's
  tests came back identical. The other 14 were rejected: ten are cut short or invalid on purpose, and four
  carry an identity discussed under Consequences. We had no independent generator for NAS.
- **Hostile input:** 71 million damaged messages in total, no panic. The most memory one message
  needed in these runs was 13 KB for NGAP and 3 KB for NAS, without trees.
- **wasm:** the wasm and native builds gave the same output for all 7,967 test messages, errors included.
  A module that uses both codecs is 911 KB, or 223 KB compressed.
- Both crates forbid or deny `unsafe` and bring in three other crates, all under licenses we allow.

## Keeping to Release 17

The crates know Release 19, and two NAS details follow Release 20. They encode newer elements without
complaint. Between V17.5 and V19, NGAP gained 11 messages and 60 information elements in existing
messages, plus additions deep inside older elements.

A check of the top-level elements after encoding is needed but not enough. Of 863 generated PDUs with
newer content, it caught 648. The other 215 had it nested. So there are three layers:

1. Our own types carry the release of every field, and building one outside the profile is an error. This
   is the real guarantee.
2. After encoding, the top-level elements are checked against a table per message and release, written by
   hand from the specification.
3. CI decodes our output with a decoder that only knows Release 17. Wireshark 4.2 implements TS 38.413
   V17.5.0 and TS 24.501 V17.11.0.

## 3GPP's files are not redistributed here

3GPP [says](https://www.3gpp.org/about-3gpp/3gpp-faqs) that code in its specifications, ASN.1 included,
may be used to build products without permission, but that copies of it, even lightly modified, may not be
passed on without permission. The OpenAPI files carry an "All rights reserved" notice, for example in
[TS 29.550](https://www.etsi.org/deliver/etsi_ts/129500_129599/129550/18.02.00_60/ts_129550v180200p.pdf).
So neither the ASN.1 nor the OpenAPI files are committed. Tools that need them get them when they run.
This is our reading, not legal advice.

The source of `oxirush-ngap` quotes ASN.1 definitions in about 1,350 comments. Depending on it copies
nothing into this repository. Vendoring it would, so those comments must be removed first.

## Consequences

- We write a wrapper and tables, not a codec, and the first phone can register sooner.
- **One person maintains the crates**, and the interface broke in nearly every release this autumn. We
  stay on 0.8.0 until there is a reason to move. The code is Apache-2.0, so we can fork it.
- If NGAP has to be replaced, `rasn` works today. NAS has no ready replacement, only a fork.
- The NAS decoder is strict. It rejects an identity whose routing indicator is written `0f ff`, as in four
  of free5GC's test messages, although Wireshark reads it. The crate's lenient mode accepts it. The wrapper
  must decide when to use that, or some phones may be refused.
- `rasn` and `pycrate` stay useful as independent checks in tests, outside the product.

## Alternatives

- **Generate NGAP with `rasn`.** The best fallback. It would still leave NAS open, and its typed access to information elements did not compile with the current
  runtime, so we would write that layer.
- **hampi.** It wrote wrong bytes for valid input.
- **Write our own.** Full control, but a new aligned PER encoder would have to earn the evidence above from
  nothing, and generated NGAP alone is 66,000 lines in `oxirush-ngap`. For NAS it is possible later,
  message by message, behind the same wrapper.
