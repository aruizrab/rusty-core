# strongSwan, which encrypts what goes between the core and a radio. It is a separate program with a license of its own
# (GPL-2.0-or-later).

FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09
RUN apt-get update \
  && apt-get install -y --no-install-recommends \
    iproute2 libstrongswan-standard-plugins nftables strongswan-charon strongswan-pki strongswan-swanctl \
  && rm -rf /var/lib/apt/lists/*
COPY certificates start /usr/local/bin/
CMD ["start"]
