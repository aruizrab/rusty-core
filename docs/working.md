# Working on the core

What earlier work ran into, and what neither the compiler nor the checks tell you. [CONTRIBUTING.md](../CONTRIBUTING.md) has
the rules. Add to this page what cost you time and will cost the next one time too, and take out what a check finds by now.

## Before you start a feature

Changes to the same code that are built at the same time cost the most: every correction that one gets in its review has to
be joined into all the others, and their checks and reviews run again.

- **Work that changes the same code forms a lane, and in each lane only one change at a time is in development or
  review.** Write the code of the next one when the one before is on `main`. Until then, prepare only its design, its issue
  and its plan for tests. Lanes that do not touch each other go on at the same time.
- **Look at the lanes in [#938](https://github.com/aruizrab/rusty-core/issues/938) first.** Find the one that your code belongs
  to, and write your work in by [its priority](tracking.md#priority): behind what is as urgent, and never before what is
  in development or review already, unless it is `critical`. Leave out [what must not be public](tracking.md#what-must-not-be-public),
  such as the fix of a vulnerability. If you are not sure what you will touch, look at which files similar changes touched.
- **At most three features are in development or review at once**, over all lanes. Finish one before you start another.
  Security fixes, repairs of `main` and releases do not count, and go first in every lane.
- **What several changes need lands first**, as a small pull request of its own, and so does a refactoring. Several
  features never share a branch.
- **Work that is built already, but is not next in its lane,** waits on its branch without a pull request. It joins `main`
  once, when its turn comes, and not after every change before it.
- **Have the plan of a hard feature checked before you write code.** Hard means the core, a protocol, or several crates.
  Write the plan on the issue, with a list of what has to hold in which situation: go through [where the bugs
  were](#where-the-bugs-were) for each message, order and timer that the feature adds or changes. An agent that is new to it,
  on the model that [docs/review.md](review.md) names, gets the number of the issue and nothing else. It looks for what is
  wrong or missing in the plan and the list, and answers on the issue. Each line of the list then becomes a test. The review
  of the code stays as it is.
- **A new agent builds each feature.** It starts from the issue and this page. So when a feature lands, write on its issue
  what state it is in, and on the issue of the next one what that one needs to know.
- **Write to another agent only if it has to act**, and put what you can into one message. What is merely good to know
  goes on the issue.

## When you add something

| You add | Then also |
|---|---|
| A message or element to the codec | Put it into `samples.rs` and `any.rs` in `crates/pure/codec/tests/common`. The comparison with Wireshark and other libraries and the random tests start from there. For PFCP and GTP-U it is `user_traffic.rs` |
| An event of a node | Give it words in `crates/native/rusty-core/src/describe.rs`. Its name and that of a `DropReason` go into the event tables, so a new name for an old one changes datasets |
| An event of a node, a message or a kind of node | Add its name to `crates/portable/scenario/src/events.rs`, or no step of a scenario can wait for it. Generate `docs/scenario.schema.json` again for a new interface. Two branches can merge cleanly and miss this, and then a test fails |
| A kind of step | Add an example to the tests with `each_step_later` in `crates/portable/playback/tests/changes.rs`: a step that is added to a live run has to do the same as one that was in the file. What follows from several steps has to be worked out again when one is added |
| An order that phones carry out | Add it to `ORDERS` in [`random-scenarios.py`](../scripts/random-scenarios.py), so that it meets everything else there |
| A kind of node | Add it to `NodeKind` in `control.proto` and to `crates/portable/control/src/nodes.rs` |
| A way for a data session to end | It goes through `forget` in the SMF. Add it to `crates/portable/setup/tests/data_sessions.rs`, which looks for sessions and addresses that are left over |
| A way for a registration to end | It goes through `clean_up` in the AMF. `crates/portable/setup/tests/deregistration.rs` lets phones leave after every step of a run |
| A message between nodes | A run moves each one many times. `Message` in `crates/portable/setup/src/nodes.rs` may have 80 octets at most, so box what is larger |
| State for each phone | Run `cargo run --release --example measure phones 100000`. CI allows [10.48 KiB for a phone](../scripts/measure-scale.sh), and little of that is free. A `Vec` that grew by `push` takes room for at least four entries, so shrink what stays. A map moves up to 64 entries to add one between them, so let it hold a `Box` of anything larger than about 100 octets. If a phone then takes more than `PHONE` in `crates/portable/setup/src/memory.rs`, raise that too, or the limit of the memory of a run is wrong |
| A check of a scenario | Its time must not grow with the square of the number of steps or phones, because `serve` answers nobody while it checks a file. Try it with a file of several thousand steps |
| A `BTreeMap` or `BTreeSet` | Import it from `rusty_core_types::collections`. Clippy refuses those of the standard library, which made the download for browsers [9% larger](performance.md#a-map-of-our-own) |

A higher limit in one of these checks is a weaker check, so it [waits for the maintainer](../GOVERNANCE.md#merging).

## Where the bugs were

Most bugs that tests missed and reviewers or testers found were of these kinds. Look for them before you ask for a review:

- **Messages that overtake each other**, come twice, come late or never. An answer has to fit the question that is open now, not
  only the phone.
- **Two things at the same moment**, in both orders. What a run expects at its end was wrong most often there.
- **A second path without the rule of the first**: an update beside a registration, N2 beside Xn, a phone that sleeps, a
  restart of each function.
- **A former life.** After a restart, late messages from before must match nothing.
- **One timer for several phones.** The [label](datasets.md#labels) of a fault or of a misbehaving phone follows the causes, also
  through timers. With a shared timer, others would get the label. Give each request a timer of its own, although that is slower.
- **A size that a caller chooses**, such as a list in a call, without a limit.

These find them:

- **[`scripts/random-scenarios.py`](../scripts/random-scenarios.py)**, after a change to what phones, gNBs or the core do, or
  to what a run expects. It gives orders at the moments when something else goes on, and shows small scenarios that fail. CI
  runs 500 of them. Run more with `--first 500 --count 5000`, and a new step with `--step`. Improve the script if it cannot
  reach your change, instead of writing another one.
- **Random scenarios of your own**, for what it does not do: with faults on each interface, moving phones and restarts, and many seeds. Compare at the end what the phone, the
  gNB, the AMF, the SMF and the UPF believe.
- **The random test of N4**, after a change to the SMF, the UPF or PFCP. It loses, delays and repeats messages. Give it more
  cases than CI does: `PROPTEST_CASES=2500 cargo test --release -p rusty-core-smf --test n4`.
- **[cargo-mutants](https://mutants.rs) on the difference to `main`** (`--in-diff`). It does not take out single statements or
  parts of a condition, so do that by hand.

## While a pull request waits

- **Compile and test after each merge of `main`**, also if Git finds no conflict. A new field or variant on one side and a new use on the
  other merge cleanly and do not build. During the [trial](../GOVERNANCE.md#trial-landing-without-being-up-to-date), compile the merge on your own
  machine right before you land.
- **Write a changelog entry into [a file of its own](../changelog/README.md).** In `CHANGELOG.md` it conflicts with others, which
  costs [another review](review.md#after-the-review). If yours is still there, look where it is after a merge: if a release came out
  meanwhile, Git can put it into the section of that release without a conflict.
- **Move a branch that stands on another one** with `git rebase --onto origin/main OLD_BASE` once the other is merged. It is
  squashed on `main`, so a merge would conflict with its own commits.
- **If the check `pr-policy` was cancelled**, because the description changed right after a push, run it again.

## When you change a workflow

- **A skipped job counts as passed**, also where the check is required. The job `ci` therefore looks at the results of the
  others itself.
- **A cancelled run still needs a machine** for a job with `if: always()`, and the next run of its group waits for that.
- **To repeat something that fails only on GitHub's machines**, push a throwaway workflow with `on: push` to a branch
  without a pull request. Take it out again before you open one.

## On your machine

- **Give each worktree its own target directory.** Cargo mixes up crates of the same name otherwise, and tests an old build.
- **A debug build takes 25 GB and more.** `CARGO_INCREMENTAL=0` and `CARGO_PROFILE_DEV_DEBUG=0` help. Delete the clones that
  reviewers and testers leave in the temporary directory.
- **Without SCTP in the kernel**, as in most cloud containers, use [`check-sctp.sh`](../scripts/check-sctp.sh). It starts a
  virtual machine, also without KVM. Do not load the module on a machine that tests our own SCTP, because it ends those connections.
- **kind in a cloud container** needs `KIND_PATCH` for [`check-cluster.sh`](../scripts/check-cluster.sh), a file with these lines,
  if the container has cgroups v1 and may not protect a process from being killed when memory runs out:

  ```yaml
  kubeadmConfigPatches:
  - |
    kind: KubeletConfiguration
    failCgroupV1: false
  containerdConfigPatches:
  - |-
    [plugins."io.containerd.cri.v1.runtime"]
      restrict_oom_score_adj = true
  ```
- **Compare two builds by their event tables**, not by snapshots, which fit only the build that wrote them.
- **Measure speed several times in turn**, old and new. Equal runs differ by up to 20%.
