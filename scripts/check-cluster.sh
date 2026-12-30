#!/usr/bin/env bash
# Run deploy/batch/job.yaml as it is on a small cluster of Kubernetes, stop one of its pods midway, and check
# that its datasets are those of one machine.
# The cluster allows only pods without special rights, and its two workers share a directory of this machine as
# others share a file server.
# Usage: scripts/check-cluster.sh [image]
# Without a name it builds the image. Needs Docker, kind and kubectl, and removes the cluster at the end.
# KIND_PATCH can name a file with more lines for the configuration of kind, for machines that need them.
set -euo pipefail
cd "$(dirname "$0")/.."

job=deploy/batch/job.yaml
scenario=scenarios/first-dataset.yaml
cluster=rusty-core-check-$$
work=$(mktemp -d)
export KUBECONFIG=$work/kubeconfig # Leaves the one of the user alone.
clean() {
  local status=$?
  if ((status != 0)); then
    kubectl describe jobs,pods,pvc >&2 || true
    kubectl logs --selector job-name=rusty-core-batch --prefix --tail 20 >&2 || true
  fi
  # The files belong to the user of the image, so only root in a container can delete them.
  docker exec "$cluster-worker" find /shared -mindepth 1 -delete || true
  kind delete cluster --name "$cluster" || true
  docker rmi "$image" || true
  rm -rf "$work"
}
trap clean EXIT
fail() { echo "error: $1" >&2; exit 1; }

# A name of its own, so that the image of a release on this machine stays what it is.
image=rusty-core-check:$$
if [[ $# -gt 0 ]]; then docker tag "$1" "$image"; else docker build --tag "$image" .; fi
parts=$(sed -nE 's/^ +completions: ([0-9]+).*/\1/p' "$job")
seeds=$(sed -nE 's/^ +- 1-([0-9]+)$/\1/p' "$job")
each=$((seeds / parts))

mkdir --mode 777 "$work/shared"
cat >"$work/kind.yaml" <<END
kind: Cluster
apiVersion: kind.x-k8s.io/v1alpha4
nodes:
  - role: control-plane
  - role: worker
    extraMounts: [{hostPath: $work/shared, containerPath: /shared}]
  - role: worker
    extraMounts: [{hostPath: $work/shared, containerPath: /shared}]
END
[[ -z ${KIND_PATCH:-} ]] || cat "$KIND_PATCH" >>"$work/kind.yaml"
kind create cluster --name "$cluster" --config "$work/kind.yaml" --wait 120s
kind load docker-image --name "$cluster" "$image"
# Only in the cluster it has the name that the file asks for, and so is not downloaded.
name=$(sed -nE 's/^ +image: (.*)$/\1/p' "$job")
for worker in "$cluster-worker" "$cluster-worker2"; do
  docker exec "$worker" ctr --namespace k8s.io images tag "docker.io/library/$image" "$name"
done

# The volume that a cluster with a file server would have. The usual one of kind cannot be shared.
kubectl delete storageclass --all
kubectl create --filename - <<'END'
apiVersion: storage.k8s.io/v1
kind: StorageClass
metadata:
  name: shared
  annotations: {storageclass.kubernetes.io/is-default-class: "true"}
provisioner: kubernetes.io/no-provisioner
---
apiVersion: v1
kind: PersistentVolume
metadata: {name: shared}
spec:
  storageClassName: shared
  accessModes: [ReadWriteMany]
  capacity: {storage: 10Gi}
  hostPath: {path: /shared, type: Directory}
END
kubectl create namespace batch
kubectl label namespace batch pod-security.kubernetes.io/enforce=restricted
kubectl config set-context --current --namespace batch

kubectl create configmap rusty-core-scenarios --from-file "$scenario"
kubectl apply --filename "$job"

# Part 1 makes the seeds 2, 6 and so on. Its pod is stopped once it has made one of them.
done_by_part_1() {
  local count=0 seed
  for ((seed = 2; seed <= seeds; seed += parts)); do
    [[ ! -e $work/shared/many/first-dataset-seed-$seed.json ]] || count=$((count + 1))
  done
  echo "$count"
}
of_part_1=(--selector "job-name=rusty-core-batch,batch.kubernetes.io/job-completion-index=1")
for ((i = 0; $(done_by_part_1) == 0; i++)); do
  ((i < 1200)) || fail "part 1 did not finish any run"
  sleep 0.1
done
stopped=$(kubectl get pods "${of_part_1[@]}" --output name)
kubectl delete "$stopped" --now
before=$(done_by_part_1)
echo "stopped $stopped after $before of $each runs"
((before < each)) || fail "the pod was stopped too late to show anything"

for ((i = 0; ; i++)); do
  # One question that gets no answer is no reason to give up.
  ended=$(kubectl get job rusty-core-batch --output jsonpath='{.status.conditions[?(@.status=="True")].type}' || true)
  [[ $ended != *Fail* ]] || fail "the Job failed"
  [[ $ended != *Complete* ]] || break
  ((i < 600)) || fail "the Job did not end within ten minutes"
  sleep 1
done
again=$(kubectl logs "${of_part_1[@]}" --tail 1)
[[ $again == "part 1/$parts: $each of $each runs succeeded, "*" finished before, "* ]] ||
  fail "the pod after it did not go on with the part: $again"
kubectl get pods --output wide

# All of it on one machine, without Kubernetes.
mkdir --mode 777 "$work/shared/one"
docker run --rm --volume "$work/shared/one:/runs" --volume "$PWD/scenarios:/scenarios:ro" "$image" \
  batch --seeds "1-$seeds" --record /runs/many "/$scenario" | tail -n 1
[[ $(find "$work/shared/many" -name manifest.json | wc -l) == "$seeds" ]] || fail "there are not $seeds datasets"
# Only host.json says when and where a run was made.
diff --recursive --brief --exclude host.json "$work/shared/one/many" "$work/shared/many" ||
  fail "the datasets of the cluster differ from those of one machine"
echo "the $seeds datasets of the cluster are those of one machine"
