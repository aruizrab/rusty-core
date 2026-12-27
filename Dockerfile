# Builds the image that docs/container.md describes.

FROM rust:1.100.1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f AS program
ARG TARGETARCH
WORKDIR /source
COPY . .
# rust-toolchain.toml decides the version of Rust. If the image above has another one, rustup gets the right one.
# The memory allocator and the cryptography of TLS are C, which needs a compiler for musl.
RUN apt-get update \
  && apt-get install -y --no-install-recommends musl-tools
# A static program for the architecture of the machine that builds. Rust brings what it links with.
RUN rustup target add "$(uname -m)-unknown-linux-musl" \
  && cargo build --release --locked --package rusty-core --features run --target "$(uname -m)-unknown-linux-musl"
RUN mkdir -p "/$TARGETARCH" \
  && cp -R LICENSE scenarios "target/$(uname -m)-unknown-linux-musl/release/rusty-core" "/$TARGETARCH/"

# What the image gets. For a release, scripts/build-release-image.sh replaces the stage above with the
# signed archives, one directory for each architecture. Nothing here runs a program for the other one.
FROM --platform=$BUILDPLATFORM rust:1.100.1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f AS files
ARG TARGETARCH
COPY --from=program "/$TARGETARCH/" /image/
RUN mkdir /image/runs \
  && chmod -R u=rwX,go=rX /image \
  && chown -R 0:0 /image \
  && chown 65532:65532 /image/runs # A new volume there takes its owner from this directory.
# The same as `setcap cap_net_raw+p` (docs/sctp.md), which this image lacks: revision 2 without "effective",
# bit 13 as permitted, and nothing to inherit (capabilities(7), linux/capability.h).
RUN ["python3", "-c", "import os, struct; os.setxattr('/image/rusty-core', 'security.capability', struct.pack('<5I', 0x02000000, 1 << 13, 0, 0, 0))"]

# Has certificates, time zones and a list of users, but no shell and no libraries.
FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5
LABEL org.opencontainers.image.source=https://github.com/aruizrab/rusty-core \
  org.opencontainers.image.description="A deterministic 5G core with simulated radios and phones" \
  org.opencontainers.image.licenses=Apache-2.0
COPY --from=files /image/ /
WORKDIR /
USER 65532:65532
ENTRYPOINT ["/rusty-core"]
