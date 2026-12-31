# The command line

Everything that Rusty Core can do starts with one program, `rusty-core`.
[Installing](install.md) says how to get it.

`rusty-core --help` prints this:

```text
Usage:
  rusty-core sim [--seed <number>] <file> [<directory>]
                                       Run a scenario on virtual time, and record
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
                                       Make a call of the control API of a live core
  rusty-core validate <file>           Check a scenario without running it
  rusty-core presets [<name>]          List the profiles of phones and the limits that a
                                       scenario can use by name, or print one of them
  rusty-core schema                    Print the JSON Schema of scenario files
  rusty-core --version                 Print the version
  rusty-core <command> --help          Explain a command, with its options and their
                                       defaults, an example and its exit codes
```

Only the program for Linux has `run`.

**Each command explains itself.** `rusty-core sim --help`, `rusty-core sim -h` and `rusty-core help sim` print what `sim` does, its arguments, its
options with their defaults, what it writes and where, an example, its exit codes, and where to find more. [Below](#what-each-command-says) are
these texts. So does each call of a live core: `rusty-core call create-run --help` has its fields, and everything that the answer can have.
Whoever asks for help starts nothing, whatever else is in the command.

## Commands

| Command | For | More |
|---|---|---|
| `validate` | Finding mistakes in a scenario. Prints its hash, or each problem with its line and column | [Scenarios](scenarios.md) |
| `presets` | Typical phones and ready-made limits that a scenario can name, with all of their values and where these come from | [Presets](presets.md) |
| `schema` | The JSON Schema of scenario files, for editors and programs. It is the same as [`scenario.schema.json`](scenario.schema.json) | [Scenarios](scenarios.md#format) |
| `sim` | One run, as fast as possible | [Scenarios](scenarios.md#run) |
| `batch` | Many scenarios, or one with many seeds | [Many at once](scenarios.md#many-at-once) |
| `play`, `restore`, `fork` | Going through a run step by step, saving it and going on later | [Playing](playing.md) |
| `run` | A core in real time, for radios and phones outside | [Run](run.md) |
| `serve` | Controlling runs from other programs, over gRPC or REST | [Control API](control-api.md) |
| `call` | Making any call of that API from a shell, a script or a prompt, on this machine or another | [Control API](control-api.md#command-line) |

## What they have in common

- **Recording:** `sim`, `play`, `restore`, `fork` and `run` record if a directory is their last argument, and `batch` with
  `--record`. In `play`, `restore` and `fork`, [`record`](playing.md#record-a-part) also starts it at any moment. The directory must not exist yet, so nothing is overwritten. The directory above it is made if it is missing.
  `sim` and `batch` give it its name only [once it is complete](scenarios.md#run).
  Only the directory of `batch` may exist, because a batch [goes on where it was](scenarios.md#many-at-once).
  [Datasets](datasets.md) describes the files.
- **Exit code:** it says whether trying the same command again can help.

  | Code | Means | Again? |
  |---|---|---|
  | 0 | It worked | No need |
  | 1 | Something was in the way, such as a full disk, a file that is missing, or output that nobody takes | Can help |
  | 2 | The command is wrong, or a path in it cannot be right, for example because the new directory is there already, or a file that it names has a mistake: a scenario, a snapshot, a configuration, keys. Or a scenario is too large for a [limit](scenarios.md#limits). Nothing is recorded | Not before you change it |
  | 3 | `sim`, `play`, `restore`, `fork`, `batch`: a run failed, or reached a [limit](scenarios.md#limits). It is recorded all the same, if there is a directory | It would fail again, unless it reached `--max-time`: that is real time, so a machine that has less to do can help |

  `batch` gives 1 if trying again can help any of its runs, and otherwise 3 if any failed, also because of its scenario. Its 2 is only for
  the command. `call` gives 1 for [every call that fails](control-api.md#command-line), because the core only says why in words.
  If the output cannot be written, `sim` gives 1 although the recording is complete.
- **What counts as failed:** a run in which a phone or gNB [did not get what it should](scenarios.md#run), unless the scenario has
  [limits](scenarios.md#limits-of-the-network) or a step that interferes with messages or nodes, such as a fault or a restart. A run in which a step
  [never began or was cut short](scenarios.md#waiting-for-something-to-happen) always failed, unless the step is `optional`.
- **Output:** what happens goes to standard output, and problems go to standard error. A large run prints many lines, so
  send them to a file or through `tail`.
- **No questions:** no command waits for an answer, so all work in scripts. `play`, `restore` and `fork` read their commands
  from standard input, and `call` does if it names no call.
- **No settings elsewhere:** nothing comes from environment variables or a file in your home directory. Only `call` can take
  the address, the token file and the certificates of a core from variables.

## What each command says

A test compares these texts with the program.

### `sim`

```text
Usage: rusty-core sim [<option>...] <file> [<directory>]

Runs a scenario on virtual time, as fast as possible, and prints what happens.
The same scenario, seed and version give the same bytes.

Arguments:
  <file>       The scenario, in YAML
  <directory>  Where to record the run. It must not exist yet. By default,
               nothing is recorded

Options:
  --seed <number>              Use this seed, a number from 0 on. By default,
                               that of the scenario
  --max-phones <count>         Refuse a scenario with more phones. By default,
                               any number
  --max-events <count>         End a run after so many events. By default, never
  --max-time <time>            End a run after this real time, such as 90s,
                               10min or 2h. By default, never
  --max-memory-mib <count>     Refuse or end a run that needs about this much
                               memory, besides 20 to 40 MiB of the program
                               itself. By default, never
  --max-recording-mib <count>  End a recording of this size, and with it the
                               run, except in `play`, `restore` and `fork`. By
                               default, never
  --help, -h                   Print this

Output:
  standard output  The hash of the scenario and the seed. Then a line for each
                   thing that happens, with its time in seconds, and a summary
                   at the end. With many phones, these are very many lines
  standard error   What is wrong, and notes
  <directory>      events.parquet with all that happened, where each row of the
                   kind `fault` is something that a fault struck,
                   phones.parquet, a pcapng file for each interface in `capture`
                   of the scenario, metrics.txt, scenario.yaml,
                   scenario-full.yaml with the values of presets if it uses
                   some, host.json, manifest.json with the checksums, and
                   validation.json, whose `valid` says whether the recording is
                   valid. One that a limit ended is not

A scenario to start from:
  format: 2
  seed: 1
  network: {plmn: 999-70, slices: ["1"]}
  gnbs:
    gnb-1: {id: 000001/24, tracking_area: "000001"}
  phones:                    # Or {}
    phone-1: {supi: imsi-999700000000001, gnb: gnb-1}
  groups:                    # Many phones alike: meters-1 to meters-20.
    # Instead of open_session_after and traffic, a group can have a preset, such
    # as profile: smart_meter/1. See `rusty-core presets`.
    meters: {count: 20, first_supi: imsi-999700000001001, gnbs: [gnb-1],
             open_session_after: 1s, traffic: {readings: {every: 5s,
               uplink: {packets: 2, octets: 200}}}}
  timeline:                  # Steps with names of your choice
    join: {at: 1s, who: phone-1, do: register}
    all: {at: 1s, who: meters, do: register, over: 5s}
    connect: {at: 2s, who: phone-1, do: open_session}
    check: {at: 4s, who: phone-1, do: ping}
    # Faults. Interfaces are radio, n2 (gNB to AMF), n3 (gNB to UPF), n4, xn,
    # sbi and n6. Others: drop, duplicate and change strike messages, restart a
    # function of the core, disconnect cuts a gNB off, and fail switches it off.
    slow: {at: 3s, for: 3s, who: {interface: n3, to: upf}, do: delay, by: 20ms}
    late: {at: 1s, for: 5s, who: {interface: n2}, do: delay, by: 50ms}
  capture: {interfaces: [n1, n2, n3, n4]}
  stop: {at: 30s}

Example:
  rusty-core sim --seed 7 my.yaml runs/first

Exit codes:
  0  All phones and gNBs got what they should. But in a scenario with limits or
     a step that interferes (`drop`, `delay`, `change`, `duplicate`, `restart`,
     `fail` or `disconnect`), they do not count, so read in the last lines what
     did not work
  1  Something was in the way, such as a full disk or a missing file. Trying
     again can help
  2  The command or the file is wrong, the new directory exists already, or the
     scenario is too large for a limit. Nothing was recorded
  3  A phone or gNB did not get what it should, a step that is not `optional`
     never began or was cut short, or the run reached a limit. It is recorded
     all the same, and would end like this again, unless the limit was
     --max-time

More:
  rusty-core validate <file>                    Finds mistakes in a scenario
  rusty-core schema                             What a scenario file can have
  rusty-core presets                            Typical phones and limits that a
                                                scenario can name
  rusty-core call stream-labeled-events --help  Explains the columns of
                                                events.parquet
  https://github.com/aruizrab/rusty-core/blob/main/docs/scenarios.md
```

### `batch`

```text
Usage: rusty-core batch [<option>...] <file>...

Runs many scenarios side by side, each with every seed, and prints a line for
each run. Started again with the same directory, it does only what is missing.
Runs that ended there by themselves count, also if the limits are others now.

Arguments:
  <file>...  The scenarios, in YAML

Options:
  --seeds <first>-<last>       Run each file once with each of these seeds, or
                               with one, such as 7. By default, once with its
                               own
  --jobs <count>               How many runs go on at the same time. By default,
                               as many as there are processors
  --part <index>/<count>       Do only this part of the runs, counted from 0,
                               such as 0/50. By default, all of them
  --record <directory>         Record each run in a directory of its own in this
                               one, which may exist. By default, nothing is
                               recorded
  --then <program>             Start this program with the directory of each
                               recording as its argument, also of those that
                               were finished before and that it did not get yet.
                               Needs --record. By default, none
  --then-delete                Delete each recording after that program had it.
                               Needs --then. By default, they stay
  --max-phones <count>         Refuse a scenario with more phones. By default,
                               any number
  --max-events <count>         End a run after so many events. By default, never
  --max-time <time>            End a run after this real time, such as 90s,
                               10min or 2h. By default, never
  --max-memory-mib <count>     Refuse or end a run that needs about this much
                               memory, besides 20 to 40 MiB of the program
                               itself. By default, never
  --max-recording-mib <count>  End a recording of this size, and with it the
                               run, except in `play`, `restore` and `fork`. By
                               default, never
  --help, -h                   Print this

Output:
  standard output                        A line for each run,
                                         `<file>-seed-<number>: ` and its
                                         summary, with `failed: ` before it if
                                         it failed. The last line says how many
                                         succeeded
  standard error                         What is wrong, and notes
  <directory>/<file>-seed-<number>       The recording of a run, as `sim` makes
                                         it
  <directory>/<file>-seed-<number>.json  A line of JSON about it: `name`,
                                         `scenario`, `seed`, `version`,
                                         `succeeded`, `valid`, `result`,
                                         `sha256`, `handed_over` and `deleted`
                                         if there was a program, and `cut_by` if
                                         a limit ended it

Example:
  rusty-core batch --seeds 1-3 --record runs/many my.yaml

Exit codes:
  0  All runs succeeded. As with `sim`, that does not say that phones got what
     they should in a scenario with limits or a step that interferes, such as
     `fail`
  1  Something was in the way of some of them, such as a full disk, a missing
     file or the program of --then. Trying again can help
  2  The command is wrong. Nothing was run
  3  Runs failed, as with 3 of `sim`, reached a limit or have a wrong scenario,
     and trying again would not help any of them

More:
  rusty-core sim --help       Has a scenario to start from
  rusty-core validate <file>  Finds mistakes in a scenario
  rusty-core schema           What a scenario file can have
  rusty-core presets          Typical phones and limits that a scenario can name
  https://github.com/aruizrab/rusty-core/blob/main/docs/scenarios.md#many-at-once
```

### `run`

```text
Usage: rusty-core run <configuration> <keys> [<directory>]

Runs a core in real time, with real sockets, for radios and phones outside,
until it is interrupted with Ctrl+C or the signal TERM. Only the program for
Linux can do this. If the kernel has no SCTP, the program needs root or the
right cap_net_raw, and says so.

Arguments:
  <configuration>  The network, its addresses and who may attach, in YAML
  <keys>           The phones and their keys, in YAML
  <directory>      Where to record the run. It must not exist yet. By default,
                   nothing is recorded

Options:
  --help, -h  Print this

Output:
  standard output  A line for each thing that happens, as with `sim`, at most
                   100 in a second about each function of the core
  standard error   What is wrong, and notes
  <directory>      events.parquet with all that happened, a pcapng file for each
                   interface in `capture`, metrics.txt, configuration.yaml,
                   host.json, manifest.json and validation.json

A configuration:
  format: 1
  network:
    plmn: 999-70               # The same as in the SIMs and the gNBs
    slices: [1, 2-0000FF]      # Type, and a differentiator if there is one
    ciphering: nea2            # Of the signaling of phones, or nea0 for none
  n2:
    addresses: [127.0.0.5]     # Of this machine, for gNBs, on SCTP port 38412
    sctp: auto                 # Or user_space or kernel
  n3: {address: 127.0.0.5}     # For the packets of phones, on UDP port 2152
  # Only format, plmn and slices are needed, and the link below has more keys.
  # By default, every gNB may attach, and phones reach only a simulated host,
  # 198.51.100.1, which answers pings.
  # To let them reach real networks:
  #   n6: {access: sockets, allow: [192.168.1.0/24]}
  # To let only some gNBs attach:
  #   gnbs: [{id: 000001/24, addresses: [127.0.0.1]}]
  capture:                     # For a recording
    interfaces: [n2, n3, n4]

Keys:
  format: 1
  subscribers:                # Make your own keys: `openssl rand -hex 16`
    - supi: imsi-999700000000001
      k: 00112233445566778899aabbccddeeff    # As in the SIM
      opc: 63bfa50ee6523365ff14c1f45f88737d  # OPc, not OP

Example:
  rusty-core run core.yaml keys.yaml runs/first

Exit codes:
  0  It ran until it was interrupted
  1  Something was in the way, such as an address that is taken, and trying
     again can help. Or a second signal ended it at once, and the recording is
     not complete
  2  The command or a file is wrong, or the new directory exists already

More:
  https://github.com/aruizrab/rusty-core/blob/main/docs/run.md
```

### `play`

```text
Usage: rusty-core play [<option>...] <file> [<directory>]

Runs a scenario step by step or in real time, with commands from standard input,
one on each line.

Arguments:
  <file>       The scenario, in YAML
  <directory>  Where to record the run. It must not exist yet. By default,
               nothing is recorded

Options:
  --max-phones <count>         Refuse a scenario with more phones. By default,
                               any number
  --max-events <count>         End a run after so many events. By default, never
  --max-time <time>            End a run after this real time, such as 90s,
                               10min or 2h. By default, never
  --max-memory-mib <count>     Refuse or end a run that needs about this much
                               memory, besides 20 to 40 MiB of the program
                               itself. By default, never
  --max-recording-mib <count>  End a recording of this size, and with it the
                               run, except in `play`, `restore` and `fork`. By
                               default, never
  --help, -h                   Print this

Commands on standard input, one on each line:
  step [n]        Make n steps, or 1. In a step, one node handles one input, or
                  a fault acts
  message [n]     Go on until n messages have arrived, or 1
  event <number>  Go on until the event with this number, as `id` in the event
                  table
  to <time>       Go on until everything up to this time has happened, such as
                  1.5, 1.5s or 1500ms
  play [speed]    Play in real time, or that many times as fast. Slower if the
                  machine cannot do it. The next line pauses it at once, so a
                  program has to wait before it sends one
  end             Go on until the scenario ends
  record <dir>    Record what happens from here on, in a new directory
  stop            End the recording. The run stays where it is
  save <file>     Save where the run is, for the commands `restore` and `fork`
                  of the program
  where           Say where the run is
  help            Show this
  quit            Stop here, without a check of what phones and gNBs got
                  An empty line repeats the last step or message. After a line
                  with a mistake, it goes on. Without more lines, the program
                  ends as with `quit`, but plays to the end first if it is
                  playing

Output:
  standard output  The hash of the scenario and the seed, and a line for each
                   thing that happens, as with `sim`
  standard error   Answers to commands, such as where the run is, and what is
                   wrong
  <directory>      events.parquet with all that happened, where each row of the
                   kind `fault` is something that a fault struck,
                   phones.parquet, a pcapng file for each interface in `capture`
                   of the scenario, metrics.txt, scenario.yaml,
                   scenario-full.yaml with the values of presets if it uses
                   some, host.json, start.json if the recording began later than
                   the run, snapshot.json if it began later or was stopped
                   earlier than the run, or somebody changed the run,
                   manifest.json with the checksums, and validation.json, whose
                   `valid` says whether the recording is valid. One that a limit
                   ended is not

Example:
  printf 'to 1.5\nsave saved.json\nend\n' | rusty-core play my.yaml

Exit codes:
  0  All phones and gNBs got what they should. But in a scenario with limits or
     a step that interferes (`drop`, `delay`, `change`, `duplicate`, `restart`,
     `fail` or `disconnect`), they do not count, so read in the last lines what
     did not work
  1  Something was in the way, such as a full disk or a missing file. Trying
     again can help
  2  The command or the file is wrong, the new directory exists already, or the
     scenario is too large for a limit. Nothing was recorded
  3  A phone or gNB did not get what it should, a step that is not `optional`
     never began or was cut short, or the run reached a limit. It is recorded
     all the same, and would end like this again, unless the limit was
     --max-time

More:
  rusty-core sim --help          Has a scenario to start from
  rusty-core restore <snapshot>  Goes on from a run that was saved
  rusty-core serve               Lets other programs control runs
  https://github.com/aruizrab/rusty-core/blob/main/docs/playing.md
```

### `restore`

```text
Usage: rusty-core restore [<option>...] <snapshot> [<directory>]

Goes on from where a run was saved, with the commands of `play` from standard
input. A recording has everything from the start of the run, also what was
before it was saved. Only the same version of the program can do that.

Arguments:
  <snapshot>   The file that `save` in `play` or the call `save-run` wrote
  <directory>  Where to record the run. It must not exist yet. By default,
               nothing is recorded

Options:
  --max-phones <count>         Refuse a scenario with more phones. By default,
                               any number
  --max-events <count>         End a run after so many events. By default, never
  --max-time <time>            End a run after this real time, such as 90s,
                               10min or 2h. By default, never
  --max-memory-mib <count>     Refuse or end a run that needs about this much
                               memory, besides 20 to 40 MiB of the program
                               itself. By default, never
  --max-recording-mib <count>  End a recording of this size, and with it the
                               run, except in `play`, `restore` and `fork`. By
                               default, never
  --help, -h                   Print this

Commands on standard input, one on each line:
  step [n]        Make n steps, or 1. In a step, one node handles one input, or
                  a fault acts
  message [n]     Go on until n messages have arrived, or 1
  event <number>  Go on until the event with this number, as `id` in the event
                  table
  to <time>       Go on until everything up to this time has happened, such as
                  1.5, 1.5s or 1500ms
  play [speed]    Play in real time, or that many times as fast. Slower if the
                  machine cannot do it. The next line pauses it at once, so a
                  program has to wait before it sends one
  end             Go on until the scenario ends
  record <dir>    Record what happens from here on, in a new directory
  stop            End the recording. The run stays where it is
  save <file>     Save where the run is, for the commands `restore` and `fork`
                  of the program
  where           Say where the run is
  help            Show this
  quit            Stop here, without a check of what phones and gNBs got
                  An empty line repeats the last step or message. After a line
                  with a mistake, it goes on. Without more lines, the program
                  ends as with `quit`, but plays to the end first if it is
                  playing

Output:
  standard output  The hash of the scenario and the seed, and a line for each
                   thing that happens, as with `sim`
  standard error   Answers to commands, such as where the run is, and what is
                   wrong
  <directory>      events.parquet with all that happened, where each row of the
                   kind `fault` is something that a fault struck,
                   phones.parquet, a pcapng file for each interface in `capture`
                   of the scenario, metrics.txt, scenario.yaml,
                   scenario-full.yaml with the values of presets if it uses
                   some, host.json, start.json if the recording began later than
                   the run, snapshot.json if it began later or was stopped
                   earlier than the run, or somebody changed the run,
                   manifest.json with the checksums, and validation.json, whose
                   `valid` says whether the recording is valid. One that a limit
                   ended is not

Example:
  echo end | rusty-core restore saved.json runs/restored

Exit codes:
  0  All phones and gNBs got what they should. But in a scenario with limits or
     a step that interferes (`drop`, `delay`, `change`, `duplicate`, `restart`,
     `fail` or `disconnect`), they do not count, so read in the last lines what
     did not work
  1  Something was in the way, such as a full disk or a missing file. Trying
     again can help
  2  The command or the file is wrong, the new directory exists already, or the
     scenario is too large for a limit. Nothing was recorded
  3  A phone or gNB did not get what it should, a step that is not `optional`
     never began or was cut short, or the run reached a limit. It is recorded
     all the same, and would end like this again, unless the limit was
     --max-time

More:
  rusty-core play --help  How to save a run
  rusty-core fork --help  The same, as a new run
  https://github.com/aruizrab/rusty-core/blob/main/docs/playing.md#save-and-restore
```

### `fork`

```text
Usage: rusty-core fork [<option>...] <snapshot> [<directory>]

Goes on from where a run was saved, like `restore`, but as a new run. `parent`
in the manifest.json of its recording has the SHA-256 of the snapshot.

Arguments:
  <snapshot>   The file that `save` in `play` or the call `save-run` wrote
  <directory>  Where to record the run. It must not exist yet. By default,
               nothing is recorded

Options:
  --max-phones <count>         Refuse a scenario with more phones. By default,
                               any number
  --max-events <count>         End a run after so many events. By default, never
  --max-time <time>            End a run after this real time, such as 90s,
                               10min or 2h. By default, never
  --max-memory-mib <count>     Refuse or end a run that needs about this much
                               memory, besides 20 to 40 MiB of the program
                               itself. By default, never
  --max-recording-mib <count>  End a recording of this size, and with it the
                               run, except in `play`, `restore` and `fork`. By
                               default, never
  --help, -h                   Print this

Commands on standard input, one on each line:
  step [n]        Make n steps, or 1. In a step, one node handles one input, or
                  a fault acts
  message [n]     Go on until n messages have arrived, or 1
  event <number>  Go on until the event with this number, as `id` in the event
                  table
  to <time>       Go on until everything up to this time has happened, such as
                  1.5, 1.5s or 1500ms
  play [speed]    Play in real time, or that many times as fast. Slower if the
                  machine cannot do it. The next line pauses it at once, so a
                  program has to wait before it sends one
  end             Go on until the scenario ends
  record <dir>    Record what happens from here on, in a new directory
  stop            End the recording. The run stays where it is
  save <file>     Save where the run is, for the commands `restore` and `fork`
                  of the program
  where           Say where the run is
  help            Show this
  quit            Stop here, without a check of what phones and gNBs got
                  An empty line repeats the last step or message. After a line
                  with a mistake, it goes on. Without more lines, the program
                  ends as with `quit`, but plays to the end first if it is
                  playing

Output:
  standard output  The hash of the scenario and the seed, and a line for each
                   thing that happens, as with `sim`
  standard error   Answers to commands, such as where the run is, and what is
                   wrong
  <directory>      events.parquet with all that happened, where each row of the
                   kind `fault` is something that a fault struck,
                   phones.parquet, a pcapng file for each interface in `capture`
                   of the scenario, metrics.txt, scenario.yaml,
                   scenario-full.yaml with the values of presets if it uses
                   some, host.json, start.json if the recording began later than
                   the run, snapshot.json if it began later or was stopped
                   earlier than the run, or somebody changed the run,
                   manifest.json with the checksums, and validation.json, whose
                   `valid` says whether the recording is valid. One that a limit
                   ended is not

Example:
  echo end | rusty-core fork saved.json runs/forked

Exit codes:
  0  All phones and gNBs got what they should. But in a scenario with limits or
     a step that interferes (`drop`, `delay`, `change`, `duplicate`, `restart`,
     `fail` or `disconnect`), they do not count, so read in the last lines what
     did not work
  1  Something was in the way, such as a full disk or a missing file. Trying
     again can help
  2  The command or the file is wrong, the new directory exists already, or the
     scenario is too large for a limit. Nothing was recorded
  3  A phone or gNB did not get what it should, a step that is not `optional`
     never began or was cut short, or the run reached a limit. It is recorded
     all the same, and would end like this again, unless the limit was
     --max-time

More:
  rusty-core play --help  How to save a run
  https://github.com/aruizrab/rusty-core/blob/main/docs/playing.md#save-and-restore
```

### `serve`

```text
Usage: rusty-core serve [<configuration>]

Offers the control API over gRPC and REST, with which programs create, change
and watch runs, until it is interrupted with Ctrl+C or the signal TERM. It
prints its address and its token, or the file with it.

Arguments:
  <configuration>  The address, the token, where to record, and limits, in YAML.
                   By default, http://127.0.0.1:5117 with a new token, and
                   nothing can be recorded

Options:
  --help, -h  Print this

Output:
  standard output  `listening at <address>`, then `token <token>` or `token is
                   in <file>`, and where recordings go
  standard error   What is wrong, and notes
  recordings       A directory for each recording, `recording-1` and so on, with
                   the same files as with `play`

A configuration:
  format: 1
  listen: 127.0.0.1:5117
  # To make a token: (umask 077; openssl rand -hex 32 >token)
  token_file: token               # By default, a new token for each start
  recordings: {directory: runs}   # By default, nothing can be recorded

Example:
  rusty-core serve server.yaml

Exit codes:
  0  It ran until it was interrupted
  1  Something was in the way, such as an address that is taken. Trying again
     can help
  2  The command or a file is wrong

More:
  rusty-core call --help  Makes calls of this API
  https://github.com/aruizrab/rusty-core/blob/main/docs/control-api.md
```

### `call`

```text
Usage: rusty-core call [<option>...] [<call> [<field>=<value>...]]

Calls the control API of a live core. Without a call, it reads calls from
standard input, one on each line.

  --core <address>        Where the core is. By default http://127.0.0.1:5117
  --token <file>          The file with its token
  --certificates <file>   Those to trust, for a core with https
  --json                  Print answers as JSON, one on each line
  --to <file>             Write the answer into a new file. If all of it is one
                          text, such as a saved run, only that text

The first three can also be in RUSTY_CORE_ADDRESS, RUSTY_CORE_TOKEN_FILE and
RUSTY_CORE_CERTIFICATES. A value @<file> is the content of that file, and @- is
that of standard input. A value that starts with @ needs another one before it.
Repeat a field that takes a list.

  --help, -h              Print this, or after a call what it takes and answers

Output:
  standard output  The answer: a field on each line without the empty ones, and
                   of a stream an event on each line, then one with `cursor`.
                   With --json, one object on each line with all fields
  standard error   Why a call failed, and the prompt

With a terminal, `quit` or Ctrl+D ends the prompt. From a file or another
program, the first call that fails ends it. Start a core with
`rusty-core serve`, which prints its address and token.

Example:
  rusty-core call --token token create-run scenario=@my.yaml

Exit codes:
  0  The core did it
  1  The call failed. Standard error says why, such as `NOT_FOUND: there is no
     run run-7`
  2  There is no such call, field or option, or a field is missing. Nothing was
     sent. In a line of standard input, such a mistake gives 1

More:
  rusty-core serve --help  Starts a core
  https://github.com/aruizrab/rusty-core/blob/main/docs/control-api.md

Calls, each with its fields in `rusty-core call <call> --help`:
  hello
      What core this is, and what it can do
  create-run
      Makes a run from a scenario
  list-runs
      All runs, in the order in which they were made
  get-run
      One run: where it is, and how many phones and gNBs it has
  delete-run
      Ends a run and forgets it
  play
      Lets the time of a run go on, until it is paused or ends
  pause
      Stops the time of a run, between two events
  step
      Goes on by a little, as fast as possible, and pauses there
  change-run
      Adds phones and steps, such as faults, to a run, also while it plays
  fork-run
      Makes another run that is in the same place and has the same past
  save-run
      Saves where a run is, to go on from there later, also after the core ended
  restore-run
      Makes a run from a snapshot
  start-recording
      Records everything that happens in a run from now on
  stop-recording
      Ends the recording of a run, which goes on as before
  list-nodes
      The nodes of a run and their state at this moment, page by page
  stream-events
      What happens in the network of a run, from its start or from a cursor on
  stream-labeled-events
      What StreamEvents has, with labels and with all that the scenario does
```

### `validate`

```text
Usage: rusty-core validate <file>

Checks a scenario without running it. Prints its hash and its seed, or each
problem with its line and column.

Arguments:
  <file>  The scenario, in YAML

Options:
  --help, -h  Print this

Output:
  standard output  `<file>: valid`, the hash and the seed, after hints about
                   what is probably not meant
  standard error   Each problem, as `<file>:<line>:<column>: ` and what is wrong

Example:
  rusty-core validate my.yaml

Exit codes:
  0  The scenario is valid
  1  Something was in the way, such as a missing file. Trying again can help
  2  The command or the scenario is wrong

More:
  rusty-core sim --help  Has a scenario to start from
  rusty-core schema      What a scenario file can have
  rusty-core presets     Typical phones and limits that a scenario can name
  https://github.com/aruizrab/rusty-core/blob/main/docs/scenarios.md#format
```

### `presets`

```text
Usage: rusty-core presets [<name>]

Lists the profiles of typical phones and the limits of networks that a scenario
can use by their names, such as `profile: smart_meter/1` for a phone or a group
and `limits: {preset: crowded_place/1}`, or prints one of them with all of its
values and where these come from.

Arguments:
  <name>  The preset to print, with its version. By default, all are listed

Options:
  --help, -h  Print this

Output:
  standard output  A name and a description on each line, or one preset in YAML
                   that a scenario can have under `profiles` or as its `limits`
  standard error   What is wrong, and notes

Example:
  rusty-core presets smart_meter/1

Exit codes:
  0  It worked
  1  The output could not be written
  2  The command is wrong, or there is no such preset

More:
  rusty-core sim --help  Has a scenario to start from
  rusty-core schema      What a scenario file can have
  https://github.com/aruizrab/rusty-core/blob/main/docs/presets.md
```

### `schema`

```text
Usage: rusty-core schema

Prints the JSON Schema of scenario files, for editors and programs. It describes
every key.

Options:
  --help, -h  Print this

Output:
  standard output  The JSON Schema, which is JSON
  standard error   What is wrong, and notes

Example:
  rusty-core schema >scenario.schema.json

Exit codes:
  0  It worked
  1  The output could not be written
  2  The command is wrong

More:
  rusty-core sim --help       Has a scenario to start from
  rusty-core presets          Typical phones and limits that a scenario can name
  rusty-core validate <file>  Finds mistakes in a scenario
  https://github.com/aruizrab/rusty-core/blob/main/docs/scenarios.md#format
```
