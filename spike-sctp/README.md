Throwaway code behind docs/adr/0007-sctp-backends.md. Not for reuse.

- `us/`: raw-socket test program with three engines: `sctp-proto`, `dcsctp`, and `mini`, a prototype.
- `peer/`: kernel SCTP peer. `ngap.py` made the NGAP bytes in `ngap.hex`.
- `ci.sh`: Kubernetes and runner checks.
- `vm/`: kernel peer in QEMU. It expects Ubuntu's 6.8.0-163 kernel image and modules under /tmp/spike/vm.
