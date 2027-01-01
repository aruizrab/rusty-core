# Builds UERANSIM, an outside simulator of radios and phones, from its unchanged source. It is a separate program with
# a license of its own (AGPL-3.0).

FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake g++ libsctp-dev make
ADD https://github.com/aligungr/UERANSIM.git#e22e057c6c460ccc5df0d8604b53f1e2dc0890c2 /source
RUN cmake -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTS=OFF -S /source -B /build \
  && cmake --build /build --parallel "$(nproc)" --target nr-gnb nr-ue nr-cli

FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd
RUN apt-get update \
  && apt-get install -y --no-install-recommends curl iproute2 iputils-ping libsctp1 socat tcpdump \
  && rm -rf /var/lib/apt/lists/*
# UERANSIM adds its routing tables to this file, which iproute2 no longer has in /etc.
RUN mkdir -p /etc/iproute2 && cp /usr/share/iproute2/rt_tables /etc/iproute2/
COPY --from=build /build/nr-gnb /build/nr-ue /build/nr-cli /usr/local/bin/
