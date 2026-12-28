# The core in a virtual machine with a kernel of its own, one without SCTP, so that it has to use its own (docs/sctp.md).
# Containers share one kernel, which has to have SCTP for the simulators. scripts/check-simulators.sh uses this.

FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09 AS build
RUN apt-get update && apt-get install -y --no-install-recommends busybox-static cpio gcc libc6-dev
# Only the kernel itself, without any module. Drivers for a virtual machine are built in.
WORKDIR /kernel
RUN kernel=$(apt-cache depends linux-image-virtual | sed -n 's/.*Depends: \(linux-image-[0-9].*\)/\1/p') \
  && apt-get download "$kernel" && dpkg -x ./*.deb . && mv boot/vmlinuz-* /vmlinuz
WORKDIR /machine
COPY crates/native/transport/tests/node/user.c /
COPY deploy/core-in-vm/init .
RUN mkdir bin dev proc sys && cp /bin/busybox bin && gcc -static -O2 -o bin/user /user.c
COPY --from=core /rusty-core bin/
RUN find . | cpio --quiet -o -H newc | gzip -1 >/files

FROM ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09
RUN apt-get update \
  && apt-get install -y --no-install-recommends cpio iproute2 qemu-system-x86 \
  && rm -rf /var/lib/apt/lists/*
COPY --from=build /vmlinuz /files /
COPY deploy/core-in-vm/start /usr/local/bin/
ENTRYPOINT ["start"]
