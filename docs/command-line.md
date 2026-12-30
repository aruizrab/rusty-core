# The command line

Everything that Rusty Core can do starts with one program, `rusty-core`.
[Installing](install.md) says how to get it.

`rusty-core --help` prints this:

```text
Usage:
  rusty-core sim <file> [<directory>]  Run a scenario on virtual time, and record
                                       it in a new directory
  rusty-core batch [--seeds <first>-<last>] [--jobs <count>]
                   [--part <index>/<count>] [--record <directory>]
                   [--then <program> [--then-delete]] <file>...
                                       Run many scenarios side by side, each with
                                       every seed, and record each in a directory
                                       of its own. With --part, do only one of
                                       several parts, counted from 0. With --then,
                                       start a program with each directory, and
                                       with --then-delete, delete it afterwards
  rusty-core run <configuration> <keys> [<directory>]
                                       Run a core for radios outside until it is
                                       interrupted, and record it in a new directory
  rusty-core play <file> [<directory>] Run a scenario step by step or in real time,
                                       with commands from standard input
  rusty-core restore <snapshot> [<directory>]
                                       Go on from where `save` in `play` saved a run
  rusty-core fork <snapshot> [<directory>]
                                       The same, as a new run that names the saved one
    --max-phones <count>, --max-events <count>, --max-time <time>,
    --max-memory-mib <count>, --max-recording-mib <count>
                                       With sim, batch, play, restore and fork: end a
                                       run that goes beyond, such as one from a file
                                       of somebody else
  rusty-core serve [<configuration>]   Offer the control API, with which programs
                                       create and watch runs, until it is interrupted
  rusty-core call [<option>...] [<call> [<field>=<value>...]]
                                       Make a call of the control API of a live
                                       core. --help lists the calls and options
  rusty-core validate <file>           Check a scenario without running it
  rusty-core presets [<name>]          List the profiles of phones that a scenario can
                                       use by their names, or print one of them
  rusty-core schema                    Print the JSON Schema of scenario files
  rusty-core --version                 Print the version
```

Only the program for Linux has `run`. `--help` works only without a command before it, except for `call`
([#798](https://github.com/aruizrab/rusty-core/issues/798)).

## Commands

| Command | For | More |
|---|---|---|
| `validate` | Finding mistakes in a scenario. Prints its hash, or each problem with its line and column | [Scenarios](scenarios.md) |
| `presets` | Typical phones that a scenario can name, with all of their values and where these come from | [Presets](presets.md) |
| `schema` | The JSON Schema of scenario files, for editors and programs. It is the same as [`scenario.schema.json`](scenario.schema.json) | [Scenarios](scenarios.md#format) |
| `sim` | One run, as fast as possible | [Scenarios](scenarios.md#run) |
| `batch` | Many scenarios, or one with many seeds | [Many at once](scenarios.md#many-at-once) |
| `play`, `restore`, `fork` | Going through a run step by step, saving it and going on later | [Playing](playing.md) |
| `run` | A core in real time, for radios and phones outside | [Run](run.md) |
| `serve` | Controlling runs from other programs, over gRPC or REST | [Control API](control-api.md) |
| `call` | Making any call of that API from a shell, a script or a prompt, on this machine or another | [Control API](control-api.md#command-line) |

## What they have in common

- **Recording:** `sim`, `play`, `restore`, `fork` and `run` record if a directory is their last argument, and `batch` with
  `--record`. The directory must not exist yet, so nothing is overwritten. The directory above it is made if it is missing.
  Only the directory of `batch` may exist, because a batch [goes on where it was](scenarios.md#many-at-once).
  [Datasets](datasets.md) describes the files.
- **Exit code:** 0 if it worked, 1 if it did not, and 2 if the command itself is wrong. For `sim`, `play` and `batch`, a
  run in which a phone or gNB [did not get what it should](scenarios.md#run) counts as failed, unless the scenario has a step
  that interferes with messages or nodes, such as a fault or a restart. A run in which a step
  [never began or was cut short](scenarios.md#waiting-for-something-to-happen) always counts as failed, unless the step is `optional`.
- **Output:** what happens goes to standard output, and problems go to standard error. A large run prints many lines, so
  send them to a file or through `tail`.
- **No questions:** no command waits for an answer, so all work in scripts. `play`, `restore` and `fork` read their commands
  from standard input, and `call` does if it names no call.
- **No settings elsewhere:** nothing comes from environment variables or a file in your home directory. Only `call` can take
  the address, the token file and the certificates of a core from variables.
