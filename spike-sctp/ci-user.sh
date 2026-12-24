cd spike-sctp; rustup target add x86_64-unknown-linux-musl >/dev/null 2>&1; (cd us; cargo build -q --release --target x86_64-unknown-linux-musl) || exit 1
mkdir i; cp us/target/x86_64-unknown-linux-musl/release/us i/
printf 'FROM alpine:3 AS b\nRUN apk add -q libcap\nCOPY us /p\nCOPY us /ep\nRUN setcap cap_net_raw+p /p && setcap cap_net_raw+ep /ep\nFROM scratch\nCOPY us /none\nCOPY --from=b /p /ep /\n' > i/Dockerfile; docker build -q -t us:1 i
kind create cluster --wait 90s >/dev/null 2>&1; kind load docker-image us:1 >/dev/null 2>&1; kubectl version | tail -1; docker exec kind-control-plane containerd --version
t(){ cat <<Y | kubectl apply -f - >/dev/null
apiVersion: v1
kind: Pod
metadata: {name: $1}
spec: {restartPolicy: Never, containers: [{name: c, image: "us:1", imagePullPolicy: Never, command: [$2, raw], securityContext: $3}]}
Y
}
N='runAsNonRoot: true, runAsUser: 1000'; A='capabilities: {drop: [ALL], add: [NET_RAW]}'; D='capabilities: {drop: [ALL]}'
t none-granted /none "{$N, $A, allowPrivilegeEscalation: true}"
t p-granted-escalation-true /p "{$N, $A, allowPrivilegeEscalation: true}"
t p-granted-escalation-false /p "{$N, $A, allowPrivilegeEscalation: false}"
t p-denied-escalation-false /p "{$N, $D, allowPrivilegeEscalation: false}"
t ep-granted-escalation-false /ep "{$N, $A, allowPrivilegeEscalation: false}"
t ep-denied-escalation-false /ep "{$N, $D, allowPrivilegeEscalation: false}"
t ep-denied-escalation-true /ep "{$N, $D, allowPrivilegeEscalation: true}"
sleep 15; for p in $(kubectl get pod -o name); do echo "== $p"; kubectl logs $p 2>&1 | tail -4; kubectl get $p -o jsonpath='{.status.containerStatuses[0].state.*.message}{"\n"}'; done
