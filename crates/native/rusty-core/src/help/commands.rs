//! What the help says about each command.

/// A scenario that shows the most common parts.
pub(super) const SCENARIO: &str = "\
format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"]}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: \"000001\"}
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
";

/// The most common parts for a core with radios outside.
pub(super) const CONFIGURATION: &str = "\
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
";

/// Not for any real network.
pub(super) const KEYS: &str = "\
format: 1
subscribers:                # Make your own keys: `openssl rand -hex 16`
  - supi: imsi-999700000000001
    k: 00112233445566778899aabbccddeeff    # As in the SIM
    opc: 63bfa50ee6523365ff14c1f45f88737d  # OPc, not OP
";

/// All but `format` have a default.
pub(super) const SERVER: &str = "\
format: 1
listen: 127.0.0.1:5117
# To make a token: (umask 077; openssl rand -hex 32 >token)
token_file: token               # By default, a new token for each start
recordings: {directory: runs}   # By default, nothing can be recorded
";

/// The commands of `play`, which it reads line by line.
pub(crate) const PLAYING: &[Entry] = &[
    (
        "step [n]",
        "Make n steps, or 1. In a step, one node handles one input, or a fault acts",
    ),
    ("message [n]", "Go on until n messages have arrived, or 1"),
    (
        "event <number>",
        "Go on until the event with this number, as `id` in the event table",
    ),
    (
        "to <time>",
        "Go on until everything up to this time has happened, such as 1.5, 1.5s or 1500ms",
    ),
    (
        "play [speed]",
        "Play in real time, or that many times as fast. Slower if the machine cannot do it. The next line pauses \
         it at once, so a program has to wait before it sends one",
    ),
    ("end", "Go on until the scenario ends"),
    (
        "record <dir>",
        "Record what happens from here on, in a new directory",
    ),
    ("stop", "End the recording. The run stays where it is"),
    (
        "save <file>",
        "Save where the run is, for the commands `restore` and `fork` of the program",
    ),
    ("where", "Say where the run is"),
    ("help", "Show this"),
    (
        "quit",
        "Stop here, without a check of what phones and gNBs got",
    ),
    (
        "",
        "An empty line repeats the last step or message. After a line with a mistake, it goes on. Without more \
         lines, the program ends as with `quit`, but plays to the end first if it is playing",
    ),
];

/// Options of all commands that run a scenario, which [`crate::limits`] reads.
pub(super) const LIMITS: &[Entry] = &[
    (
        "--max-phones <count>",
        "Refuse a scenario with more phones. By default, any number",
    ),
    (
        "--max-events <count>",
        "End a run after so many events. By default, never",
    ),
    (
        "--max-time <time>",
        "End a run after this real time, such as 90s, 10min or 2h. By default, never",
    ),
    (
        "--max-memory-mib <count>",
        "Refuse or end a run that needs about this much memory, besides 20 to 40 MiB of the program itself. By \
         default, never",
    ),
    (
        "--max-recording-mib <count>",
        "End a recording of this size, and with it the run, except in `play`, `restore` and `fork`. By default, \
         never",
    ),
];

pub(super) const HELP: Entry = ("--help, -h", "Print this");

const WORKED: Entry = ("0", "It worked");

/// What a run can end with.
const ENDS: &[Entry] = &[
    (
        "0",
        "All phones and gNBs got what they should. But in a scenario with limits or a step that interferes (`drop`, \
         `delay`, `change`, `duplicate`, `restart`, `fail` or `disconnect`), they do not count, so read in the last \
         lines what did not work",
    ),
    (
        "1",
        "Something was in the way, such as a full disk or a missing file. Trying again can help",
    ),
    (
        "2",
        "The command or the file is wrong, the new directory exists already, or the scenario is too large for a \
         limit. Nothing was recorded",
    ),
    (
        "3",
        "A phone or gNB did not get what it should, a step that is not `optional` never began or was cut short, or \
         the run reached a limit. It is recorded all the same, and would end like this again, unless the limit was \
         --max-time",
    ),
];

const DIRECTORY: Entry = (
    "<directory>",
    "Where to record the run. It must not exist yet. By default, nothing is recorded",
);

/// Something that somebody can write or get, and what it means.
pub(super) type Entry = (&'static str, &'static str);

/// What there is to know about a command.
pub(super) struct Command {
    pub(super) name: &'static str,
    /// What to write after the name.
    pub(super) takes: &'static str,
    pub(super) about: &'static str,
    pub(super) arguments: &'static [Entry],
    pub(super) options: &'static [Entry],
    /// Whether it takes [`LIMITS`] too.
    pub(super) has_limits: bool,
    pub(super) example: &'static str,
    /// What it reads from standard input.
    pub(super) input: &'static [Entry],
    /// What it writes, and where.
    pub(super) output: &'static [Entry],
    /// Files to start from, each with what it is.
    pub(super) files: &'static [Entry],
    pub(super) exits: &'static [Entry],
    /// Other commands that help with it.
    pub(super) see: &'static [Entry],
    /// Its part of the documentation.
    pub(super) page: &'static str,
}

const PROBLEMS: Entry = ("standard error", "What is wrong, and notes");

/// With the files that only some commands write.
macro_rules! recording {
    ($more:literal) => {
        (
            "<directory>",
            concat!(
                "events.parquet with all that happened, where each row of the kind `fault` is something that a fault \
                 struck, phones.parquet, a pcapng file for each interface in `capture` of the scenario, metrics.txt, \
                 scenario.yaml, scenario-full.yaml with the values of presets if it uses some, host.json, ",
                $more,
                "manifest.json with the checksums, and validation.json, whose `valid` says whether the recording is \
                 valid. One that a limit ended is not",
            ),
        )
    };
}

const RECORDING: Entry = recording!("");
const PLAYED_RECORDING: Entry = recording!(
    "start.json if the recording began later than the run, snapshot.json if it began later or was \
     stopped earlier than the run, or somebody changed the run, "
);

const PLAYED: Entry = (
    "standard output",
    "The hash of the scenario and the seed, and a line for each thing that happens, as with `sim`",
);

const ANSWERS: Entry = (
    "standard error",
    "Answers to commands, such as where the run is, and what is wrong",
);

const START: Entry = ("rusty-core sim --help", "Has a scenario to start from");
const SCHEMA: Entry = ("rusty-core schema", "What a scenario file can have");
const PRESETS: Entry = (
    "rusty-core presets",
    "Typical phones and limits that a scenario can name",
);

/// All but `call`, which explains itself with what the definition of the API says.
pub(super) const COMMANDS: &[Command] = &[
    Command {
        name: "sim",
        takes: "[<option>...] <file> [<directory>]",
        about: "Runs a scenario on virtual time, as fast as possible, and prints what happens. The same scenario, \
                seed and version give the same bytes.",
        arguments: &[("<file>", "The scenario, in YAML"), DIRECTORY],
        options: &[(
            "--seed <number>",
            "Use this seed, a number from 0 on. By default, that of the scenario",
        )],
        has_limits: true,
        example: "rusty-core sim --seed 7 my.yaml runs/first",
        input: &[],
        output: &[
            (
                "standard output",
                "The hash of the scenario and the seed. Then a line for each thing that happens, with its time \
                 in seconds, and a summary at the end. With many phones, these are very many lines",
            ),
            PROBLEMS,
            RECORDING,
        ],
        files: &[("A scenario to start from", SCENARIO)],
        exits: ENDS,
        see: &[
            ("rusty-core validate <file>", "Finds mistakes in a scenario"),
            SCHEMA,
            PRESETS,
            (
                "rusty-core call stream-labeled-events --help",
                "Explains the columns of events.parquet",
            ),
        ],
        page: "scenarios.md",
    },
    Command {
        name: "batch",
        takes: "[<option>...] <file>...",
        about: "Runs many scenarios side by side, each with every seed, and prints a line for each run. Started \
                again with the same directory, it does only what is missing. Runs that ended there by \
                themselves count, also if the limits are others now.",
        arguments: &[("<file>...", "The scenarios, in YAML")],
        options: &[
            (
                "--seeds <first>-<last>",
                "Run each file once with each of these seeds, or with one, such as 7. By default, once with its \
                 own",
            ),
            (
                "--jobs <count>",
                "How many runs go on at the same time. By default, as many as there are processors",
            ),
            (
                "--part <index>/<count>",
                "Do only this part of the runs, counted from 0, such as 0/50. By default, all of them",
            ),
            (
                "--record <directory>",
                "Record each run in a directory of its own in this one, which may exist. By default, nothing is \
                 recorded",
            ),
            (
                "--then <program>",
                "Start this program with the directory of each recording as its argument, also of those that \
                 were finished before and that it did not get yet. Needs --record. By default, none",
            ),
            (
                "--then-delete",
                "Delete each recording after that program had it. Needs --then. By default, they stay",
            ),
        ],
        has_limits: true,
        example: "rusty-core batch --seeds 1-3 --record runs/many my.yaml",
        input: &[],
        output: &[
            (
                "standard output",
                "A line for each run, `<file>-seed-<number>: ` and its summary, with `failed: ` before it if it \
                 failed. The last line says how many succeeded",
            ),
            PROBLEMS,
            (
                "<directory>/<file>-seed-<number>",
                "The recording of a run, as `sim` makes it",
            ),
            (
                "<directory>/<file>-seed-<number>.json",
                "A line of JSON about it: `name`, `scenario`, `seed`, `version`, `succeeded`, `valid`, `result`, \
                 `sha256`, `handed_over` and `deleted` if there was a program, and `cut_by` if a limit ended it",
            ),
        ],
        files: &[],
        exits: &[
            (
                "0",
                "All runs succeeded. As with `sim`, that does not say that phones got what they should in a \
                 scenario with limits or a step that interferes, such as `fail`",
            ),
            (
                "1",
                "Something was in the way of some of them, such as a full disk, a missing file or the program of \
                 --then. Trying again can help",
            ),
            ("2", "The command is wrong. Nothing was run"),
            (
                "3",
                "Runs failed, as with 3 of `sim`, reached a limit or have a wrong scenario, and trying again would not \
                 help any of them",
            ),
        ],
        see: &[
            START,
            ("rusty-core validate <file>", "Finds mistakes in a scenario"),
            SCHEMA,
            PRESETS,
        ],
        page: "scenarios.md#many-at-once",
    },
    Command {
        name: "run",
        takes: "<configuration> <keys> [<directory>]",
        about: "Runs a core in real time, with real sockets, for radios and phones outside, until it is \
                interrupted with Ctrl+C or the signal TERM. Only the program for Linux can do this. If the \
                kernel has no SCTP, the program needs root or the right \
                cap_net_raw, and says so.",
        arguments: &[
            (
                "<configuration>",
                "The network, its addresses and who may attach, in YAML",
            ),
            ("<keys>", "The phones and their keys, in YAML"),
            DIRECTORY,
        ],
        options: &[],
        has_limits: false,
        example: "rusty-core run core.yaml keys.yaml runs/first",
        input: &[],
        output: &[
            (
                "standard output",
                "A line for each thing that happens, as with `sim`, at most 100 in a second about each function \
                 of the core",
            ),
            PROBLEMS,
            (
                "<directory>",
                "events.parquet with all that happened, a pcapng file for each interface in `capture`, \
                 metrics.txt, configuration.yaml, host.json, manifest.json and validation.json",
            ),
        ],
        files: &[("A configuration", CONFIGURATION), ("Keys", KEYS)],
        exits: &[
            ("0", "It ran until it was interrupted"),
            (
                "1",
                "Something was in the way, such as an address that is taken, and trying again can help. Or a \
                 second signal ended it at once, and the recording is not complete",
            ),
            (
                "2",
                "The command or a file is wrong, or the new directory exists already",
            ),
        ],
        see: &[],
        page: "run.md",
    },
    Command {
        name: "play",
        takes: "[<option>...] <file> [<directory>]",
        about: "Runs a scenario step by step or in real time, with commands from standard input, one on each \
                line.",
        arguments: &[("<file>", "The scenario, in YAML"), DIRECTORY],
        options: &[],
        has_limits: true,
        example: "printf 'to 1.5\\nsave saved.json\\nend\\n' | rusty-core play my.yaml",
        input: PLAYING,
        output: &[PLAYED, ANSWERS, PLAYED_RECORDING],
        files: &[],
        exits: ENDS,
        see: &[
            START,
            (
                "rusty-core restore <snapshot>",
                "Goes on from a run that was saved",
            ),
            ("rusty-core serve", "Lets other programs control runs"),
        ],
        page: "playing.md",
    },
    Command {
        name: "restore",
        takes: "[<option>...] <snapshot> [<directory>]",
        about: "Goes on from where a run was saved, with the commands of `play` from standard input. A recording has \
                everything from the start of the run, also what was before it was saved. Only the same \
                version of the program can do that.",
        arguments: &[
            (
                "<snapshot>",
                "The file that `save` in `play` or the call `save-run` wrote",
            ),
            DIRECTORY,
        ],
        options: &[],
        has_limits: true,
        example: "echo end | rusty-core restore saved.json runs/restored",
        input: PLAYING,
        output: &[PLAYED, ANSWERS, PLAYED_RECORDING],
        files: &[],
        exits: ENDS,
        see: &[
            ("rusty-core play --help", "How to save a run"),
            ("rusty-core fork --help", "The same, as a new run"),
        ],
        page: "playing.md#save-and-restore",
    },
    Command {
        name: "fork",
        takes: "[<option>...] <snapshot> [<directory>]",
        about: "Goes on from where a run was saved, like `restore`, but as a new run. `parent` in the manifest.json of its \
                recording has the SHA-256 of the snapshot.",
        arguments: &[
            (
                "<snapshot>",
                "The file that `save` in `play` or the call `save-run` wrote",
            ),
            DIRECTORY,
        ],
        options: &[],
        has_limits: true,
        example: "echo end | rusty-core fork saved.json runs/forked",
        input: PLAYING,
        output: &[PLAYED, ANSWERS, PLAYED_RECORDING],
        files: &[],
        exits: ENDS,
        see: &[("rusty-core play --help", "How to save a run")],
        page: "playing.md#save-and-restore",
    },
    Command {
        name: "serve",
        takes: "[<configuration>]",
        about: "Offers the control API over gRPC and REST, with which programs create, change and watch runs, \
                until it is interrupted with Ctrl+C or the signal TERM. It prints its address and its token, or \
                the file with it.",
        arguments: &[(
            "<configuration>",
            "The address, the token, where to record, and limits, in YAML. By default, http://127.0.0.1:5117 \
             with a new token, and nothing can be recorded",
        )],
        options: &[],
        has_limits: false,
        example: "rusty-core serve server.yaml",
        input: &[],
        output: &[
            (
                "standard output",
                "`listening at <address>`, then `token <token>` or `token is in <file>`, and where recordings go",
            ),
            PROBLEMS,
            (
                "recordings",
                "A directory for each recording, `recording-1` and so on, with the same files as with `play`",
            ),
        ],
        files: &[("A configuration", SERVER)],
        exits: &[
            ("0", "It ran until it was interrupted"),
            (
                "1",
                "Something was in the way, such as an address that is taken. Trying again can help",
            ),
            ("2", "The command or a file is wrong"),
        ],
        see: &[("rusty-core call --help", "Makes calls of this API")],
        page: "control-api.md",
    },
    Command {
        name: "validate",
        takes: "<file>",
        about: "Checks a scenario without running it. Prints its hash and its seed, or each problem with its line \
                and column.",
        arguments: &[("<file>", "The scenario, in YAML")],
        options: &[],
        has_limits: false,
        example: "rusty-core validate my.yaml",
        input: &[],
        output: &[
            (
                "standard output",
                "`<file>: valid`, the hash and the seed, after hints about what is probably not meant",
            ),
            (
                "standard error",
                "Each problem, as `<file>:<line>:<column>: ` and what is wrong",
            ),
        ],
        files: &[],
        exits: &[
            ("0", "The scenario is valid"),
            (
                "1",
                "Something was in the way, such as a missing file. Trying again can help",
            ),
            ("2", "The command or the scenario is wrong"),
        ],
        see: &[START, SCHEMA, PRESETS],
        page: "scenarios.md#format",
    },
    Command {
        name: "presets",
        takes: "[<name>]",
        about: "Lists the profiles of typical phones and the limits of networks that a scenario can use by their names, such as \
                `profile: smart_meter/1` for a phone or a group and `limits: {preset: crowded_place/1}`, or prints one of them \
                with all of its values and where these come from.",
        arguments: &[(
            "<name>",
            "The preset to print, with its version. By default, all are listed",
        )],
        options: &[],
        has_limits: false,
        example: "rusty-core presets smart_meter/1",
        input: &[],
        output: &[
            (
                "standard output",
                "A name and a description on each line, or one preset in YAML that a scenario can have under \
                 `profiles` or as its `limits`",
            ),
            PROBLEMS,
        ],
        files: &[],
        exits: &[
            WORKED,
            ("1", "The output could not be written"),
            ("2", "The command is wrong, or there is no such preset"),
        ],
        see: &[START, SCHEMA],
        page: "presets.md",
    },
    Command {
        name: "schema",
        takes: "",
        about: "Prints the JSON Schema of scenario files, for editors and programs. It describes every key.",
        arguments: &[],
        options: &[],
        has_limits: false,
        example: "rusty-core schema >scenario.schema.json",
        input: &[],
        output: &[
            ("standard output", "The JSON Schema, which is JSON"),
            PROBLEMS,
        ],
        files: &[],
        exits: &[
            WORKED,
            ("1", "The output could not be written"),
            ("2", "The command is wrong"),
        ],
        see: &[
            START,
            PRESETS,
            ("rusty-core validate <file>", "Finds mistakes in a scenario"),
        ],
        page: "scenarios.md#format",
    },
];
