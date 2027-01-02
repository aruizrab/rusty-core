# 1. License under Apache-2.0

Date: 2026-12-23. Status: accepted.

## Context

The license should suit a network core that operators, vendors, integrators and
researchers can adopt, in a field dense with patents. It must be approved by the
Open Source Initiative.

Other open source 5G cores have chosen differently:

- free5GC and SD-Core use Apache-2.0.
- Open5GS uses AGPL-3.0.
- Magma uses BSD-3-Clause.
- OpenAirInterface uses its own license, a modified Apache-2.0 that lets
  contributors keep charging for their patents under FRAND terms.

## Decision

Apache-2.0 alone. Contributions come in under the same license.

## Why not the others

- **MIT OR Apache-2.0**, the Rust library convention. A recipient can pick MIT,
  which has no express patent grant. That grant is the main reason to choose
  Apache-2.0 here, and this project is an application, not a library that needs
  to fit every dependency tree.
- **AGPL-3.0.** It would make those who offer a modified core over a network
  share their changes. It would also rule the project out for companies that do
  not accept AGPL code. We prefer adoption over that protection.
- **MPL-2.0.** A reasonable middle ground with a patent grant, but file-level
  copyleft adds obligations for little gain in a statically linked program.
- **BSD-3-Clause.** No express patent grant.

## Consequences

- Anyone may build a closed product on this code without giving back.
- Contributors grant a patent license for what they contribute. Nobody grants
  one for patents that third parties hold on 3GPP standards.
- Apache-2.0 code cannot be combined into GPL-2.0-only programs.
- Code from Open5GS or OpenAirInterface must not be copied into this
  repository. Their licenses are not compatible with distributing it under
  Apache-2.0.
- Dependencies must be under a license allowed in [`deny.toml`](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/deny.toml).
- Changing the license later needs the agreement of every copyright holder.
