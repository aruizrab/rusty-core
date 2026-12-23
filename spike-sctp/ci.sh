cd spike-sctp; H(){ echo; echo "######## $*"; }
H runner; uname -r; lsmod | grep -i sctp || echo "sctp not loaded"; modinfo -n sctp; ls /dev/kvm; grep -E 'CONFIG_(IP_SCTP|NF_CT_PROTO_SCTP|NETFILTER_XT_MATCH_SCTP)=' /boot/config-$(uname -r); grep -rs sctp /etc/modprobe.d
rustup target add x86_64-unknown-linux-musl >/dev/null 2>&1; (cd us; cargo build -q --release --target x86_64-unknown-linux-musl) || exit 1; gcc -O2 -static -o peer/p peer/peer.c -DREQ="\"$(cut -d' ' -f1 ngap.hex)\"" -DRESP="\"$(cut -d' ' -f2 ngap.hex)\"" || exit 1
mkdir i; cp us/target/x86_64-unknown-linux-musl/release/us i/; cp peer/p i/peer; printf 'FROM scratch\nCOPY us peer /\n' > i/Dockerfile; docker build -q -t us:1 i
kind create cluster --wait 90s 2>&1 | tail -2; kind load docker-image us:1 2>&1 | tail -1; kubectl version | tail -1
pod(){ # ns name securityContext cmd...
 local ns=$1 n=$2 sc=$3; shift 3; local args=$(printf '"%s",' "$@"); cat <<Y | kubectl apply -f - 2>&1 | grep -v created
apiVersion: v1
kind: Pod
metadata: {name: $n, namespace: $ns, labels: {app: $n}}
spec: {restartPolicy: Never, terminationGracePeriodSeconds: 0, containers: [{name: c, image: "us:1", imagePullPolicy: Never, command: [${args%,}], securityContext: $sc}]}
Y
}
for l in privileged baseline restricted; do kubectl create ns $l >/dev/null; kubectl label ns $l pod-security.kubernetes.io/enforce=$l >/dev/null; done
RAW='{capabilities: {drop: [ALL], add: [NET_RAW]}}'; RES='{runAsNonRoot: true, runAsUser: 1000, allowPrivilegeEscalation: false, capabilities: {drop: [ALL]}, seccompProfile: {type: RuntimeDefault}}'
out(){ for i in $(seq 15); do p=$(kubectl -n $1 get pod $2 -o jsonpath='{.status.phase}' 2>/dev/null); [ "$p" = Succeeded -o "$p" = Failed ] && break; sleep 1; done; echo "-- $1/$2:"; kubectl -n $1 logs $2 2>&1 | tail -${3:-6}; }
H "1. module absent: user space in pods, only NET_RAW"
pod privileged amf "$RAW" /us mini server 0.0.0.0 0.0.0.0 38412; kubectl -n privileged wait --for=condition=Ready pod/amf --timeout=30s >/dev/null; IP=$(kubectl -n privileged get pod amf -o jsonpath='{.status.podIP}')
kubectl -n privileged expose pod amf --port 38412 --protocol SCTP >/dev/null; CIP=$(kubectl -n privileged get svc amf -o jsonpath='{.spec.clusterIP}'); sleep 2
pod privileged c-pod "$RAW" /us mini client 0.0.0.0 $IP 38412 500 1000; pod privileged c-svc "$RAW" /us mini client 0.0.0.0 $CIP 38412 500 1000
out privileged c-pod; out privileged c-svc; lsmod | grep sctp || echo "sctp still not loaded"
H "2. what each policy level gives (caps probe opens a raw socket; the kernel socket line comes later)"
sed -i 's/x/x/' ngap.hex
pod baseline add-raw "$RAW" /us raw; pod baseline default-root '{}' /us raw; pod baseline user1000 '{runAsUser: 1000}' /us raw; pod privileged user1000-add '{runAsUser: 1000, capabilities: {add: [NET_RAW]}}' /us raw; pod restricted res "$RES" /us raw
for p in baseline/default-root baseline/user1000 privileged/user1000-add restricted/res; do out ${p%/*} ${p#*/}; done; lsmod | grep sctp || echo "sctp still not loaded"
H "3. does an unprivileged pod asking for a kernel SCTP socket load the module?"
pod restricted ask "$RES" /us caps; out restricted ask; lsmod | grep sctp || echo "sctp still not loaded"
H "4. install and load the module on the node"
sudo modprobe sctp || { sudo apt-get update -qq >/dev/null; sudo apt-get install -y -qq linux-modules-extra-$(uname -r) >/dev/null 2>&1; sudo modprobe sctp; }; lsmod | grep sctp
H "5. module present: same user-space pods again"
pod privileged c-pod2 "$RAW" /us mini client 0.0.0.0 $IP 38412 5 1000; out privileged c-pod2
H "6. module present: kernel sockets, restricted policy, no capabilities"
pod restricted kamf "$RES" /peer server 0.0.0.0 38412; kubectl -n restricted wait --for=condition=Ready pod/kamf --timeout=30s >/dev/null; KIP=$(kubectl -n restricted get pod kamf -o jsonpath='{.status.podIP}'); sleep 1
pod restricted kc "$RES" /peer client 0.0.0.0 $KIP 38412 500 1000 0; out restricted kc; pod restricted ask2 "$RES" /us caps; out restricted ask2
H "7. module unloaded, then does the ask in step 3 load it now that it is installed?"
kubectl -n restricted delete pod --all --force >/dev/null 2>&1; sleep 3; sudo rmmod sctp; lsmod | grep sctp || echo unloaded; pod restricted ask3 "$RES" /us caps; out restricted ask3; lsmod | grep sctp || echo "sctp not loaded"
