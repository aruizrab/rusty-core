cd /tmp/spike
nohup qemu-system-x86_64 -accel tcg -cpu max -m 512 -smp 2 -nographic -no-reboot -kernel vm/root/boot/vmlinuz-* -initrd vm/ir.gz -append "console=ttyS0 quiet mod=1 a0=172.30.1.50 a1=172.30.2.50" -netdev tap,id=a,ifname=tapa,script=no,downscript=no -device virtio-net-pci,netdev=a,mac=52:54:00:00:01:50 -netdev tap,id=b,ifname=tapb,script=no,downscript=no -device virtio-net-pci,netdev=b,mac=52:54:00:00:02:50 > vm/log 2>&1 </dev/null &
echo $! > vm/pid
for i in $(seq 40); do grep -q VM-READY vm/log && break; sleep 1; done; tail -3 vm/log
