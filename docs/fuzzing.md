# Fuzzing

A fuzz target feeds one part of the core with octets that a program makes up and changes, and fails if the part
panics, takes too much memory or time, or breaks a rule that the target checks. The targets are in
[`fuzz/fuzz_targets`](../fuzz/fuzz_targets). Most take a decoder. `amf` and `upf` run a whole core with a few phones,
and lose, repeat, change or flood the messages to one function while the run goes on.

| When | How long | Where |
|---|---|---|
| On each pull request | 30 seconds for each target | `scripts/fuzz.sh`, in [CI](../.github/workflows/ci.yml) |
| Every night at 03:23 UTC | An hour for each target | `scripts/fuzz-night.sh`, in a [workflow of its own](../.github/workflows/fuzz.yml) |

GitHub starts the nightly run by its schedule, but often hours late, and it may leave one out. The
[nightly round](breaking.md) that tries to break the core looks whether one began within 24 hours, and
otherwise starts it.

The nightly run keeps the inputs that reach different code, and the next night goes on from them. If it finds
something, it keeps nothing new, so that the inputs of earlier nights are still there after the fix.

## When something was found

A night that finds something opens the issue "Nightly fuzzing found a problem". While that is open, later nights
add their reports to it. Nights that find nothing say nothing.

If a target does not even compile, the run of the workflow fails. If something goes wrong later, but there is no
finding, that is reported like one, because what the targets printed may say too much for a public log.

A finding may be a [vulnerability](../SECURITY.md), and everybody can read the issues, logs and artifacts here.
So the issue has the report encrypted, and the log does not say which target failed.

1. **Decrypt it.** Copy the newest block, from `BEGIN` to `END`, to a file. The key is not in the repository: the
   maintainer's agents have it in the files of their project, as `fuzzing/age-key.txt`.

   ```sh
   age --decrypt --identity age-key.txt report.age | tar -xz --one-top-level=report
   ```

   It holds the commit, the end of the log, and for each target that failed its smallest finding, if there is one, and what it printed.
   Without the key, run `scripts/fuzz-night.sh` yourself, which leaves what it finds in `fuzz/artifacts`.
2. **Repeat it** with `cargo fuzz run --sanitizer none TARGET FILE`. `cargo fuzz tmin` makes the input smaller.
3. **Decide whether it is a vulnerability.** It is if a released version has the fault and somebody else can send it the input,
   also in a file. Then the maintainer opens a draft [advisory](https://github.com/aruizrab/rusty-core/security/advisories)
   before anything about it is public. Otherwise say on the issue what is wrong, without the input until it is fixed.
4. **Fix it**, with the octets as a test, and close the issue with the pull request. The fix of a vulnerability
   [goes another way](../SECURITY.md#how-a-fix-gets-out).

To replace the key, make one with `age-keygen`, and put the public one in `scripts/fuzz-night.sh`.
Reports from before need the old one.
