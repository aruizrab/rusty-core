#!/bin/busybox sh
# shellcheck shell=dash
# The first program of the virtual machine. It has two links to the test, and runs the
# commands that the test writes to the second serial port.
/bin/busybox --install -s /bin
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t devtmpfs dev /dev
# shellcheck disable=SC2154 # The kernel sets it, from its command line.
[ "$sctp" = false ] || /modules/load

cd /proc/sys/net || exit
for link in 0 1; do
  # The other end is no Ethernet and answers no ARP. Without it, packets go out anyway.
  ip link set eth$link arp off
  echo 0 >ipv6/conf/eth$link/accept_dad
  # An address of one link may be used on the other.
  echo 0 >ipv4/conf/eth$link/rp_filter
  ip link set eth$link up
done
echo 0 >ipv4/conf/all/rp_filter
ip address add 192.0.2.2/24 dev eth0
ip address add 198.51.100.2/24 dev eth1
ip address add 2001:db8:1::2/64 dev eth0
ip address add 2001:db8:2::2/64 dev eth1
if [ -e sctp ]; then
  # The usual values, but a tenth of each time, so that the tests take less long.
  echo 300 >sctp/rto_initial
  echo 100 >sctp/rto_min
  echo 6000 >sctp/rto_max
  echo 3000 >sctp/hb_interval
  echo 20 >sctp/sack_timeout
fi
cd /

exec </dev/ttyS1 >/dev/ttyS1 2>&1
stty -echo -onlcr
echo "kernel $(uname -r)"
while read -r line; do
  eval "$line"
done
