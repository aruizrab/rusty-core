# PacketRusher, an outside simulator of radios and phones, as its authors publish it, and tools to use its phones. It is
# a separate program (Apache-2.0).

FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09
RUN apt-get update \
  && apt-get install -y --no-install-recommends curl iproute2 iputils-ping socat tcpdump \
  && rm -rf /var/lib/apt/lists/*
COPY --from=ghcr.io/hewlettpackard/packetrusher:v2.0.0@sha256:897c1fd7cf30a6d0c0c772df038f7a71939eb330d295f5e0ec680c532483f0dd \
  /packetrusher/packetrusher /usr/local/bin/
