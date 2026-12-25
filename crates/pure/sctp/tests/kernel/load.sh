#!/bin/busybox sh
# shellcheck shell=dash
# Loads the SCTP module and what it needs. As /sbin/modprobe, it is what the kernel calls
# when a program asks for SCTP, and also for other things that this machine does not have.
case $* in
  '' | *net-pf-*-proto-132*) ;;
  *) exit 1 ;;
esac
for module in libcrc32c udp_tunnel ip6_udp_tunnel sctp; do
  /bin/busybox insmod /modules/$module.ko
done
