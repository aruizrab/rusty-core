# A host for phones of outside simulators, which they reach through the core.

FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09
RUN apt-get update \
  && apt-get install -y --no-install-recommends busybox-static socat tcpdump \
  && rm -rf /var/lib/apt/lists/*
COPY serve /usr/local/bin/serve
CMD ["serve"]
