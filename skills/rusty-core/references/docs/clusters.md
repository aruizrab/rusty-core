# On servers and clusters

[`batch`](scenarios.md#many-at-once) makes many runs on one machine. This page is about more: a server that works
without you, several of them, a Kubernetes cluster, or a program of yours that starts the runs.

They all rest on the same: each run is one process that needs nothing but its files. It opens no network connection,
needs no kernel module and no special right, and shares nothing with the runs next to it. So any machine will do, and
the same scenario, seed and version give the same bytes there.

[How many runs a machine makes in an hour](performance.md#runs-per-hour) follows from its processors, its memory and the scenario.

Everything here works with a release: [install it](install.md), or use [its image](container.md). `--part` and `--then`
are there since v0.4.0.

## A server

[`rusty-core-batch@.service`](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/deploy/batch/rusty-core-batch@.service) is a service of systemd for a normal user, to
download and change. It goes on without you, also after it was killed or the server started again. It expects the
program where [the install script](install.md) puts it, and a directory `batch` in your home directory, with the
scenarios in `scenarios`:

```sh
mkdir -p ~/batch/scenarios ~/.config/systemd/user
cp first-dataset.yaml ~/batch/scenarios/
cp rusty-core-batch@.service ~/.config/systemd/user/
loginctl enable-linger # Lets it run while you are not signed in.
systemctl --user enable --now rusty-core-batch@0-1
```

What is behind the `@` is [the part](scenarios.md#several-machines), with `-` instead of `/`. So `0-1` does
everything, and three servers do `0-3`, `1-3` and `2-3`. Change the line `ExecStart` for other scenarios, seeds or [a
program that sends each dataset away](scenarios.md#a-program-of-your-own). Then:

| To | Use |
|---|---|
| See what it did | `journalctl --user --unit rusty-core-batch@0-1` |
| See whether it runs, and whether it failed | `systemctl --user status rusty-core-batch@0-1` |
| Stop it for now | `systemctl --user stop rusty-core-batch@0-1`. `start` goes on |
| Be done with it | `systemctl --user disable rusty-core-batch@0-1`, or it looks after each start of the server whether anything is left to do |

If runs failed, the service is `failed` at the end, and all others are done. It is not started again, because a run
that failed would fail again.

## Kubernetes

[`job.yaml`](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/deploy/batch/job.yaml) is an ordinary [indexed
Job](https://kubernetes.io/docs/concepts/workloads/controllers/job/) with one pod for each part, and a volume for the
datasets. It needs Kubernetes 1.33 or newer, no operator, no queue, no right beyond that to make a Job, a volume claim
and a ConfigMap, and no setting on any machine. Its pods meet the strictest of the [Pod Security
Standards](https://kubernetes.io/docs/concepts/security/pod-security-standards/), `restricted`.

```sh
kubectl create configmap rusty-core-scenarios --from-file first-dataset.yaml
kubectl apply -f job.yaml
kubectl get job rusty-core-batch --watch # Until it is Complete, which means that all runs succeeded, or Failed.
kubectl logs --selector job-name=rusty-core-batch --tail=-1 | grep 'runs succeeded'
```

The last command shows a line for each pod that came to its end, so a part that was tried again has several, and one
whose pod is gone has none. A script has to look for `Failed` too, because `kubectl wait --for condition=complete` goes
on waiting then.

Change in the file:

- **Scenarios:** name each in `args`, such as `/scenarios/mine.yaml`, because there is no shell that knows `*`. A
  ConfigMap can have several files, but only 1 MiB.
- **Parts:** `completions` and the number behind the `/` have to be the same. If the second is larger, some runs are
  never made, and nobody says so.
- **Size of a pod:** `--jobs` and `cpu` belong together, and [memory](performance.md) is what one run needs times
  `--jobs`. Without `--jobs`, a pod without a limit makes as many runs at once as its machine has processors.
- **Volume:** the claim asks for one that all machines can write to (`ReadWriteMany`), such as NFS, and that [passes
  on file locks](scenarios.md#several-machines). If yours has a name, add `storageClassName`. The pods write as the
  group 65532. Some volumes ignore `fsGroup`, and then their directory has to belong to that group.
- **Image:** if you built it yourself, name yours. All pods need the same version.

A Job cannot be changed once it is there. `kubectl delete job rusty-core-batch` deletes neither the datasets nor what
is known about them, so after that, `kubectl apply` goes on with what is left.

### Where the datasets go

Into the volume, below `many`, with [a line about each run](scenarios.md#which-runs-there-are). If a pod dies or is
taken away:

- **What it had finished stays.** The Job starts a new pod for the same part, on any machine, and that makes only the
  runs that are missing.
- **What it had not finished is lost** and made again, with the same bytes. Half a dataset never gets its name, and
  the next pod that starts there deletes what is left of it, or the next `batch`. If none starts, it stays in
  `many/.unfinished` and only takes space.
- **A machine that no longer answers** holds its parts up: the Job starts no other pods for them, because the ones there
  may still work. It goes on when the machine is back, or when the cluster removes the machine, as many clouds do by
  themselves. If you know that it is dead, an administrator can [tell the
  cluster](https://kubernetes.io/docs/concepts/cluster-administration/node-shutdown/#non-graceful-node-shutdown), and
  within a minute the parts start again elsewhere:
  `kubectl taint nodes NAME node.kubernetes.io/out-of-service=nodeshutdown:NoExecute`. Take that off again, with a `-`
  at its end, before you use the machine once more. If it did still work, two pods made the same part, which costs
  only time.

A part gets four tries. When the cluster takes a pod away, for example to empty a machine, that does not count. If a
run fails, its part is not tried again, because it would fail again, and then the Job is `Failed`. The other parts are done even so. The logs say which runs failed, and so do the lines next to the datasets.

### Without a shared volume

If no volume can be shared, give each pod a disk of its own: put `emptyDir: {}` in place of the volume `runs` and
leave the claim out. Then the datasets have to leave the pod before it ends, so add [`--then` with a program of
yours](scenarios.md#a-program-of-your-own), which needs [an image of your
own](container.md#a-program-for-each-recording). Passwords come from a
[Secret](https://kubernetes.io/docs/concepts/configuration/secret/) as environment variables. `--then-delete` keeps
the disk small.

A pod that takes the place of another then knows nothing about it. It makes the whole part again and sends all of
it again, so your program has to replace what is there. Use more and smaller parts, so that less is lost.

## Your own program starts the runs

`batch` is the simplest way, but nothing stops another program from starting a `rusty-core sim` for each scenario
file, as many at once as you like. This one in Python runs each file in `scenarios` and records it in a directory of
its own:

```python
import os, pathlib, subprocess
from concurrent.futures import ThreadPoolExecutor

def run(scenario):
    dataset = pathlib.Path("runs") / scenario.stem
    if dataset.exists():
        return f"{scenario.stem}: was there before"
    ended = subprocess.run(["rusty-core", "sim", scenario, dataset],
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    if ended.returncode == 0:
        return f"{scenario.stem}: done"
    if ended.returncode == 3:
        return f"{scenario.stem}: recorded, but the run failed: {ended.stderr.strip()}"
    return f"{scenario.stem}: no dataset, exit code {ended.returncode}: {ended.stderr.strip()}"

with ThreadPoolExecutor(max_workers=os.cpu_count()) as runs:
    for line in runs.map(run, sorted(pathlib.Path("scenarios").glob("*.yaml"))):
        print(line, flush=True)
```

What such a program can rely on:

| Exit code | Dataset | Means |
|---|---|---|
| 0 | Complete | All is well |
| 3 | Complete | The run [did not end as it should](scenarios.md#run). It would end the same way again, unless you give it a [`--max-time`](scenarios.md#limits), which a busy machine reaches earlier |
| 2 | None | The command or the scenario is wrong, or the directory is there already |
| 1 | None | Something was in the way, such as a full disk. Trying again can help |
| Ended by a signal | None | It was killed, for example because the memory ran out. Trying again can help |

- **If the directory is there, the dataset is complete,** also after a power failure. [Until then](scenarios.md#run) it
  has another name next to it, and the same command deletes what a killed run left there. Two runs for the same
  directory at the same time are no danger: the second ends with 1. If they are on several machines, the shared file
  system must [pass on file locks](scenarios.md#several-machines).
- **Read the output or send it to `/dev/null`.** If you close standard output early, the run ends with 1, although the dataset is complete.
- **Messages:** what went wrong is on standard error, a line for each thing. Standard output has a line for each
  message in the network, so send it to `/dev/null` unless you want it.
  [`validation.json`](datasets.md#is-the-dataset-valid) says for programs whether the dataset is valid.
- **Check first:** `rusty-core validate` finds every mistake in a scenario without a run.
- **The seed** is that of the scenario, or `--seed`: `rusty-core sim --seed 7 mine.yaml runs/7`.
- **Nothing is shared:** a run reads its scenario and writes into its directory. It uses no temporary files, no
  settings, no port, and no lock but its own. Many can start in the same moment, also if the directory above theirs does not exist
  yet.
- **Processors:** start as many runs at once as there are processors. A `sim` that records can use a second one, but
  with half as many, 24 runs of `first-dataset.yaml` took 13 to 16 s on 4 processors instead of 12 s. One `batch` with
  all of them took 9 to 11 s.

If you have many files and no order of your own, start `rusty-core batch --jobs 1 --record runs mine.yaml` for each. It
prints one line, and writes down [how the run ended](scenarios.md#which-runs-there-are). Several can record into the same `runs`.

## How it is tested

[`scripts/check-cluster.sh`](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/scripts/check-cluster.sh) runs `job.yaml` as it is on a small cluster of
[kind](https://kind.sigs.k8s.io) with two workers, and stops one pod midway. All files have to be those of one
machine. CI does that when something changes that it is about, and each week.
