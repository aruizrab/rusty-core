# SCTP inside UDP: a pod in a restricted namespace, reached through a NodePort by the runner's own kernel SCTP
cd spike-sctp; rustup target add x86_64-unknown-linux-musl >/dev/null 2>&1; (cd us; cargo build -q --release --target x86_64-unknown-linux-musl) || exit 1
gcc -O2 -static -o peer/p peer/peer.c -DREQ="\"$(cut -d' ' -f1 ngap.hex)\"" -DRESP="\"$(cut -d' ' -f2 ngap.hex)\"" || exit 1
mkdir i; cp us/target/x86_64-unknown-linux-musl/release/us i/; printf 'FROM scratch\nCOPY us /\n' > i/Dockerfile; docker build -q -t us:1 i
kind create cluster --wait 90s >/dev/null 2>&1; kind load docker-image us:1 >/dev/null 2>&1; echo "######## start"; uname -r; kubectl version | tail -1
kubectl create ns r >/dev/null; kubectl label ns r pod-security.kubernetes.io/enforce=restricted >/dev/null
cat <<'Y' | kubectl apply -f -
apiVersion: v1
kind: Pod
metadata: {name: amf, namespace: r, labels: {app: amf}}
spec: {containers: [{name: c, image: "us:1", imagePullPolicy: Never, command: [/us, mini, server, 0.0.0.0, 0.0.0.0, "38412"], env: [{name: UDP, value: "9899"}], securityContext: {runAsNonRoot: true, runAsUser: 1000, readOnlyRootFilesystem: true, allowPrivilegeEscalation: false, capabilities: {drop: [ALL]}, seccompProfile: {type: RuntimeDefault}}}]}
---
apiVersion: v1
kind: Service
metadata: {name: amf, namespace: r}
spec: {type: NodePort, selector: {app: amf}, ports: [{protocol: UDP, port: 9899, nodePort: 30412}]}
Y
kubectl -n r wait --for=condition=Ready pod/amf --timeout=30s; IP=$(docker inspect -f '{{.NetworkSettings.Networks.kind.IPAddress}}' kind-control-plane); SRC=$(ip route get $IP | grep -o 'src [0-9.]*' | cut -d' ' -f2); DEV=$(ip route get $IP | grep -o 'dev [^ ]*' | cut -d' ' -f2)
sudo modprobe sctp; echo "radio $SRC -> node $IP:30412/udp"
echo "== without the settings"; timeout 8 peer/p client $SRC $IP 38412 5 100 0
sudo sysctl -w net.sctp.udp_port=9899 net.sctp.encap_port=30412
for o in on off; do [ $o = off ] && sudo ethtool -K $DEV gso off; for s in 100 1000 3000; do echo "== segmentation offload $o, $s bytes"; timeout 12 peer/p client $SRC $IP 38412 1000 $s 0; done; done; grep -E "T3Rtx" /proc/net/sctp/snmp; kubectl -n r logs amf | tail -5
