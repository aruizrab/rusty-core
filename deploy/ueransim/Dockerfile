# Builds UERANSIM, an outside simulator of radios and phones, from its unchanged source. It is a separate program with
# a license of its own (AGPL-3.0).

FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09 AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake g++ libsctp-dev make
ADD https://github.com/aligungr/UERANSIM.git#e22e057c6c460ccc5df0d8604b53f1e2dc0890c2 /source
RUN cmake -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTS=OFF -S /source -B /build \
  && cmake --build /build --parallel "$(nproc)" --target nr-gnb nr-ue nr-cli

FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09
RUN apt-get update \
  && apt-get install -y --no-install-recommends curl iproute2 iputils-ping libsctp1 socat tcpdump \
  && rm -rf /var/lib/apt/lists/*
COPY --from=build /build/nr-gnb /build/nr-ue /build/nr-cli /usr/local/bin/
