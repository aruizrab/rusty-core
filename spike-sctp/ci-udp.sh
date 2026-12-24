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
V=$(basename $(ls -d /sys/class/net/$DEV/brif/*)); echo "bridge $DEV port $V"
run(){ echo "== $*: $N messages of $Z bytes, gap $G"; timeout 6 peer/p client $SRC $IP 38412 $N $Z $G | grep -E 'OK|FAIL' || echo "stalled"; }
N=30 Z=3000 G=5; run default, one at a time; N=30 Z=1000 G=5; run default, one at a time; N=200 Z=1000 G=0; run default
for f in "gso off" "sg off" "tx off"; do sudo ethtool -K $DEV $f; run bridge $f; done
sudo ethtool -k $DEV | grep -E 'generic-seg|scatter-gather:|tx-checksum-(ip-g|sctp)|tx-sctp'
for f in "gso off" "sg off" "tx off"; do sudo ethtool -K $V $f; run port $f; done
sudo timeout 5 tcpdump -ni $DEV -w /tmp/h.pcap udp port 30412 2>/dev/null & docker exec kind-control-plane sh -c 'nstat -az | grep -E "UdpInErr|UdpInCsum|IpInDisc|IpReasm|IpFrag"'; sleep .5; N=16 Z=1400 G=0; run capture; wait; tcpdump -nr /tmp/h.pcap -v 2>/dev/null | grep -E 'length' | paste - - | awk '{print $0}' | cut -c1-230 | head -30
docker exec kind-control-plane sh -c 'nstat -az | grep -E "UdpInErr|UdpInCsum|IpInDisc|IpReasm|IpFrag"'; nstat -az | grep -E 'IpOutDis|IpFragF|UdpOutE|SctpT3Rtx'; kubectl -n r exec amf -- /us raw 2>&1 | head -2
