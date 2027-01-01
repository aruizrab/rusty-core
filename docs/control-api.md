# The control API

`rusty-core serve` offers simulated runs to programs: scripts, agents and, later, the web console. They create runs,
let them play and pause, record them, and read the state of each node and every event while it happens. The API is the same over gRPC and REST.

**It can still change with every release.** What it will do in the end is in the
[goals](goals.md#a-live-core-runs-in-the-browser).

## Try it

```sh
rusty-core serve
```

```text
listening at http://127.0.0.1:5117
token 0f1e...
```

It goes on until it is interrupted with Ctrl+C or gets the signal TERM. Streams then end with an error, and clients have three
seconds to read it, so ending can take some seconds. The runs are only in its memory, so they are gone then.

Every call needs the token. In another terminal, with curl 7.82 or later and [jq](https://jqlang.org):

```sh
token=...    # From the output above.
api=http://127.0.0.1:5117/v1alpha1
call() { curl -sS -H "Authorization: Bearer $token" "$@"; }

jq -Rs '{scenario: .}' scenarios/one-ping.yaml | call --json @- "$api/runs"    # It is run-1, and paused.
call -X POST "$api/runs/run-1:play"
call "$api/runs/run-1" | jq .state,.registered_phones
call "$api/runs/run-1/nodes?kinds=NODE_KIND_PHONE" | jq .nodes
call -N "$api/runs/run-1/events?filter.kinds=sent&filter.interfaces=n1" | jq -c '.result.events[] | [.time_ns, .node, .name]'
call -X DELETE "$api/runs/run-1"
```

## Calls

[`control.proto`](../crates/portable/control/proto/rusty_core/control/v1alpha1/control.proto) is the definition, with a
comment for each call and field.

| Call | REST | Does |
|---|---|---|
| `Hello` | `GET /v1alpha1/hello` | Says the version, what this core can do and its limits. Call it first |
| `CreateRun` | `POST /v1alpha1/runs` | Makes a run from the text of a [scenario](scenarios.md). It starts paused |
| `ListRuns` | `GET /v1alpha1/runs` | Lists the runs |
| `GetRun` | `GET /v1alpha1/runs/{run}` | Shows one: its time, and how many phones are registered |
| `DeleteRun` | `DELETE /v1alpha1/runs/{run}` | Ends a run and forgets it |
| `Play` | `POST /v1alpha1/runs/{run}:play` | Lets it go on, at the `speed` that you want and until the time that you want |
| `Pause` | `POST /v1alpha1/runs/{run}:pause` | Stops its time |
| `Step` | `POST /v1alpha1/runs/{run}:step` | Goes on by some `steps` or `messages`, to the `next_message` or to an `event`, and pauses there |
| `ChangeRun` | `POST /v1alpha1/runs/{run}:change` | Adds phones and steps, such as faults, to a run |
| `ForkRun` | `POST /v1alpha1/runs/{run}:fork` | Makes a copy of a run in the same place, which goes its own way |
| `SaveRun` | `GET /v1alpha1/runs/{run}/snapshot` | Returns the content of a file from which the run can go on later |
| `RestoreRun` | `POST /v1alpha1/runs:restore` | Makes a run from such a file |
| `StartRecording` | `POST /v1alpha1/runs/{run}:startRecording` | Records a run from now on, as a [dataset](datasets.md) on the machine of the core |
| `StopRecording` | `POST /v1alpha1/runs/{run}:stopRecording` | Completes the recording. The run goes on |
| `ListNodes` | `GET /v1alpha1/runs/{run}/nodes` | Shows the state of its functions, gNBs and phones, page by page |
| `StreamEvents` | `GET /v1alpha1/runs/{run}/events` | Streams what happens in the network, from the start or from a cursor on |
| `StreamLabeledEvents` | `GET /v1alpha1/runs/{run}/labeledEvents` | The same with [what the scenario does](#hiding-the-truth-from-an-agent), such as faults, and with labels |

An event of `StreamLabeledEvents` is a row of the [event tables](datasets.md) of a recording, with the same content. `Step` takes the `id` of
an event. That is not the `events` of a run, which only counts them, because some numbers belong to nothing that is shown.

**Changing.** A change is a piece of a [scenario](scenarios.md) with at least one of the sections `phones`, `groups` and
`timeline`, or `copies`, which only a change can have. It can also have `profiles` and `contracts` for its phones and groups,
which can use those of the run too. All its times count from now. It works while the run plays, too:

```sh
cat >change.yaml <<'END'
phones:
  late: {supi: imsi-999700000000901, gnb: gnb-1}
timeline:
  late-joins: {at: 0s, who: late, do: register}
  one-more-ping: {at: 1s, who: phone-1, do: ping}
  slow-n2: {at: 0s, for: 2s, who: {interface: n2}, do: delay, by: 50ms}
END
jq -Rs '{change: .}' change.yaml | call --json @- "$api/runs/run-1:change" | jq .event
```

- Every [step](scenarios.md#steps) of a scenario works here: what phones do, faults, slices that go away, and policies
  and limits that change. gNBs, the network and the end of the run cannot change. But if new phones move between gNBs where nobody did
  before, those gNBs get to know each other.
- `copies: {visitors: {of: people, count: 20}}` adds 20 phones like those of the group `people`, as a new group with the
  phones `visitors-1` to `visitors-20`. The group can come from the scenario or from an earlier change. Their identities
  follow the highest one of the run, unless `first_supi` says where they begin.
- New phones do nothing by themselves, also those of a copy. They need a step such as
  `visitors-arrive: {at: 0s, who: visitors, do: register, over: 10s}`, in the same change or a later one.
- Names of steps are new, too: the run cannot have a step with that name already. Steps at the same moment begin in the
  order of their names, but those of the run come first, and then those of each change.
- New steps can [wait](scenarios.md#when-a-step-begins) for others, also for those of the run. If that step has already
  begun or is over, and the wait after it too, they begin at once. What happened before the change does not count for
  `when`, and `within` begins with the change.
- Steps can be about every phone and group of the run, and [choose people](scenarios.md#who-does-a-step) by a step of the
  run, also one that is over. They are not checked for sense, because nobody knows which state the phone will be in. So a
  phone that is not registered may be told to open a session.
- The answer has the number of the event that stands for the change. Whatever follows from it goes back to it by its
  `cause` in `StreamLabeledEvents`: the registration of a new phone, the restart of a function. A fault in messages is a row
  there with the name of its step.
- If anything is wrong in it, nothing changes, and the error says in which line of the change, counted from 1.
- Changes are recorded. Saving and restoring the run repeats them at the same place, with the same events.

**Limits.** Each run has limits, which `limits` in its answers shows. `CreateRun` and `RestoreRun` can ask for stricter ones, for
example for a scenario from somebody else:

```sh
jq -Rs '{scenario: ., limits: {phones: 100, events: 1000000, seconds: 60}}' scenario.yaml |
  call --json @- "$api/runs" | jq .limits
```

| Field | Limits | Usual |
|---|---|---|
| `phones` | The phones, with those that are added later | 10,000 |
| `events` | The events | 1,000,000,000 |
| `seconds` | How long it plays or is being restored, in real time. While it is paused, no time counts, and neither for `Step` as long as its answer has the run where it should be | 86,400, a day |
| `memory_octets` | The memory for its phones, for what is on its way, for its newest events, for what gNBs know of each other, and for the text of its scenario and changes. This is an estimate, which follows from the run alone | 536,870,912, which is 512 MiB |
| `recording_octets` | The size of each recording. Only if the core can record | That of the [configuration](#configuration) |

- A run that goes beyond a limit fails: its state is `RUN_STATE_FAILED`, and `problem` says which limit it was, such as
  `the run has reached the limit of 1000000 events`. Others go on. Its events can still be read, and its recording is completed and
  [says so too](datasets.md#runs-with-limits). A run whose recording is full goes on.
- A scenario or change is refused if it has too many phones, or needs more memory from its start than the run may use. Each octet of
  the text counts as 185, because many short steps and profiles need so much.
- Except for the time, the same run always ends at the same place.
- Nobody can ask for more than the core allows, or for 0. A fork has the limits of its run, and time of its own.

**Saving.** The file holds the scenario, what was added and a place in its run ([ADR 17](adr/0017-snapshots.md)). To restore it, the core
plays the scenario again up to there, so the new run has all its events from the start. Until it is there, its state is
`RUN_STATE_RESTORING`, and it can only be shown and deleted. Only the same version of the program can restore a file.
Some damage only shows at the end. Then the state is `RUN_STATE_FAILED`, `problem` says why, and the run counts for the limit
until somebody deletes it.

```sh
call "$api/runs/run-1/snapshot" >saved.json
call --json @saved.json "$api/runs:restore"
```

`jq -j .snapshot saved.json >run.json` gives the same file as `save` in [`play`](playing.md#save-and-restore), so
`rusty-core restore run.json runs/one` can go on with it, too, and records the run from its start, with
[what was added](datasets.md#runs-that-somebody-changed). The `parent` of a fork is the name of the run that it comes from.
A file knows no names, so in the file of a fork, `parent` has the hash of a snapshot of that run.

**Recording.** If the [configuration](#configuration) says where recordings go, a run can be recorded from its start, with
`record` in `CreateRun`, or from any moment on, also while it plays:

```sh
rusty-core call create-run scenario=@scenarios/traffic.yaml record=true    # Or from somewhere in the middle:
rusty-core call start-recording run=run-1
rusty-core call stop-recording run=run-1
```

- A recording has the same files as one of [`sim`](datasets.md), also of what was [added to the run](datasets.md#runs-that-somebody-changed). One that starts
  later [says what there was](datasets.md#a-part-of-a-run) then.
- `recording` in the state of a run has its `name`, which is that of its directory: `recording-1`, `recording-2` and so on. A core
  gives no name twice, but after a new start it only knows those that are still there. No call
  can choose or read a file. The one who started the core has them, and is the only one who can delete them.
- It ends with `StopRecording` or when the run does. If the run is deleted or the core ends before that, the recording is completed
  too, but is [not valid](datasets.md#is-the-dataset-valid), because the run was cut off. So stop it first.
- At a limit, it is completed there, its state is `RECORDING_STATE_FULL`, and the run goes on.
  If the list of [what there was](datasets.md#a-part-of-a-run) alone is larger, `StartRecording` fails with `RESOURCE_EXHAUSTED`.
- If something goes wrong, for example with the disk, its state is `RECORDING_STATE_FAILED`, `problem` says why, and the run goes on. The log of
  the server says so too, with the path.
- A run waits if the disk is slower than it. Other runs and calls do not wait for that, but all wait while a recording is
  started or completed, and so also if the disk hangs then. That took up to 0.3 seconds with 10,000 phones, on a disk that works.
- A fork is not recorded with its parent. A restored run with `record` in `RestoreRun` is recorded with everything from its start.

**Streams.** The core keeps the newest events of each run, up to a limit of memory. A stream starts with the oldest, and each answer
has a `cursor`. If the connection breaks, go on with `after=<cursor>`. A reader that is too slow misses events, and
`dropped` says how many. An answer without events only says how far the stream is.

A run without a `speed` waits up to 10 ms in each turn for those who read its events, so it takes about two to three times as long, and they
usually miss nothing. That is no promise: with many readers, or a slow one, the run goes on without them. If you need every
event, play in steps with `until_ns`, and after each read on from the last `cursor`, with `stop_at_newest=true`. Or record the run with
[`sim`](datasets.md).

### Hiding the truth from an agent

Whoever tests whether an agent finds a fault can keep it from the agent. Rusty Core itself limits nothing: everybody with the
token can make every call. So the program that runs the agent makes the calls, and offers it all but these:

| Block | Because |
|---|---|
| `StreamLabeledEvents` | It has everything that the scenario does, and says which events go back to a fault |
| `SaveRun` | The file holds the scenario, with its seed, its description and all faults, also those to come |
| `ForkRun` | A fork can play ahead, and shows what will happen |
| `ChangeRun` | It answers differently if there is already a step with a name, or a phone. It can also add phones and faults |

`CreateRun` and `RestoreRun` show nothing about the runs that are there. `Play` and `Step` let time go on.

`StreamEvents` leaves out, compared to `StreamLabeledEvents`:

- events of the kinds `fault` and `step`, and all to and from `timeline`, so also what a phone is told to do by a harmless step
- the reports `Misbehaves` and `NothingToReplay` of a phone, and its timers named `Misbehave`
- everything that a phone reports, gets, sends or sets from when it [vanished](scenarios.md#phones-that-vanish) until it is back, and what
  only the simulation knows then: the message `Silence` on the radio, the timer of the gNB with that name, and at the same moment what
  the cell and the gNB do because of it, such as `Returned` and `Free` for messages that still waited. So a cell can be `Full` twice
  in a row
- the messages `Silence` and `Signal` from a gNB, which tell phones that it is off or on again when it
  [fails](scenarios.md#gnbs-that-fail). What the phones then do stays, such as their timer `Silence`, which is T310
- every `label`, and the `steps` in the `data` of `limit`, `received` and `lost`, which are the names of the steps that hold for a limit
- a `cause` that is left out itself. Instead, it has the last one before that which is not, if there is any. A node that starts and
  a [measurement](datasets.md#measurements) have none

What a fault leads to stays, because that is what the agent has to understand: a message that is sent but not received, a function that
starts again, a phone that sends nonsense. These also tell something:

- **Names.** An agent sees the names of nodes, so do not call a phone `attacker`.
- **Gaps.** The numbers of events and the `cursor` also count what is left out, and that gives away more than that something
  happened. A fault that strikes a message leaves out one event right after it was sent, a step for a phone leaves out three before
  the phone does something, and a phone that misbehaves leaves out two before each message. So an agent that looks at the numbers
  can guess most faults, and which phones misbehave. If your agent should not be able to, let the program between it and the core
  give the events numbers without gaps, also in `timer` and `cursor`, and leave out `events` and `steps` of a run.
- **A missing `cause`.** What a phone does because the scenario tells it to has no `cause` here, also if nobody hides the gaps. An honest
  phone has a few such messages, and one that misbehaves up to thousands. So the same program has to leave out every `cause`, too. What
  a phone sends, and how often, stays visible.
- **The state of phones.** `ListNodes` shows what each phone knows about itself. A run counts in `registered_phones` only phones of
  which both the phone and the core say that they are registered, and in `data_sessions` the sessions of these. So a phone that
  vanished is missing there at once, while the network still counts it. Leave all of these out for an agent that should only see
  what the network sees. In the same way, `ListNodes` shows at once that a gNB failed, as not `ready` and without phones, and
  `ready_gnbs` leaves it out, while the AMF notices it only after 20 seconds.
- **`Step`.** It also stops at events that are left out, and the `time_ns` of the run says when they happen. So `Step` with `steps: 1`
  shows when each fault begins and ends. If your agent should not see that, let it move time only with `until_ns`.
- **The hash and the seed** in the state of a run. They say nothing by themselves, but whoever has the file of the scenario can tell that
  it is that one.
- **`invalid` of a recording** says that something is wrong with the steps or faults of the scenario if one did not happen, but not
  which one.
- **Files.** An agent that can read files on the machine of the core finds the truth in a [dataset](datasets.md): in `scenario.yaml` and
  the snapshot, in the kinds, labels and causes of the event tables, and in `validation.json`.
- **The token.** With it, an agent that can reach the port makes the blocked calls itself.

### Command line

`rusty-core call` makes any of these calls, on any core that you have the token of. It knows them from the definition, so
`rusty-core call --help` lists them all, and `rusty-core call step --help` explains one with its fields:

```sh
(umask 077 && cat >token)      # Paste the token here, then Enter and Ctrl+D. Or use a token_file, see below.
export RUSTY_CORE_TOKEN_FILE=token
rusty-core call create-run scenario=@scenarios/one-ping.yaml    # With @, the content of a file.
rusty-core call play run=run-1 speed=2
rusty-core call change-run run=run-1 change=@change.yaml        # The file from "Changing" above.
rusty-core call list-nodes run=run-1 kinds=NODE_KIND_PHONE
rusty-core call stream-events run=run-1 stop_at_newest=true filter.kinds=sent filter.interfaces=n1
rusty-core call --json get-run run=run-1 | jq -r .state
rusty-core call save-run run=run-1 --to run.json                # The same file as `save` in `play` writes.
```

- `--core https://core.example.org:5117 --certificates ca.pem` reaches a core on another machine. The file has the certificate of
  the authority behind that of the core. If the core has a self-signed one, the file has that, and it must not be one of an
  authority itself (`CA:FALSE`). A core without TLS works on this machine only, because others could read the
  token on its way. `RUSTY_CORE_ADDRESS` and `RUSTY_CORE_CERTIFICATES` are for those who use the same core all the time.
- **There is no option for the token itself**, because everybody on a machine can see the options of a program.
- Without `--json`, an answer has one field on each line, without the empty ones, and a stream one event. With it, answers are those of REST,
  one on each line.
- If a call fails, the reason is on standard error, and the exit code is 1. It is 2 if the options name no such call or field, or
  if a field is missing or there twice.

Without a call, it is a prompt. In a terminal, a mistake does not end it, and Enter ends a stream that has run for a
second. Any other call is finished before the next line, so several lines can be pasted at once. From a file or another program, it
stops at the first call that fails, and says in which line it is:

```sh
printf 'step run=run-1 steps=5\nget-run run=run-1\n' | rusty-core call
```

### REST

- With `GET` and `DELETE`, fields are in the query: `page_size=10`, `filter.kinds=sent`. Repeat a name for a list.
- With `POST`, they are in a JSON object, sent with `Content-Type: application/json`.
- Answers have the names of the definition. As in all JSON made from protobuf, numbers of 64 bits are text, and octets are Base64.
- A stream has one JSON object per line: `{"result": ...}`, or `{"error": ...}` as the last one if it fails.
- Errors have a status of HTTP and `{"error": {"code": 404, "status": "NOT_FOUND", "message": "..."}}`.

### gRPC

Make a client from the definition with the tools of your language. For Python:

```sh
pip install grpcio-tools
proto=crates/portable/control/proto
python3 -m grpc_tools.protoc -I "$proto" --python_out=. --grpc_python_out=. \
  "$proto"/rusty_core/control/v1alpha1/control.proto "$proto"/google/api/*.proto
```

```python
import sys

import grpc
from rusty_core.control.v1alpha1 import control_pb2 as api, control_pb2_grpc

core = control_pb2_grpc.ControlServiceStub(grpc.insecure_channel("127.0.0.1:5117"))
token = [("authorization", f"Bearer {sys.argv[1]}")]
with open("scenarios/one-ping.yaml") as file:
    run = core.CreateRun(api.CreateRunRequest(scenario=file.read()), metadata=token).run
core.Play(api.PlayRequest(run=run), metadata=token)
for answer in core.StreamEvents(api.StreamEventsRequest(run=run), metadata=token):
    for event in answer.events:
        print(event.time_ns, event.node, event.kind, event.name)
```

## Configuration

`rusty-core serve server.yaml` reads this file. Only `format` has to be there:

```yaml
format: 1
listen: 127.0.0.1:5117     # The address and the port. This is the default.
names: [core.example.org]  # Names of the machine under which clients reach it, besides localhost.
token_file: token          # A file with the token. By default, there is a new token for each start.
tls:                       # Needed for every address that other machines can reach.
  certificate: cert.pem    # The certificate, and those between it and one that clients trust.
  key: key.pem             # Its private key, without a password.
recordings:                # Without this, nobody can record.
  directory: runs          # Each recording gets a directory in this one, which is made if it is missing. An
                           # error at the start says if nothing can be written there.
  size_limit_mib: 1024     # A recording ends when its files have this size. This is the default.
  total_limit_mib: 10240   # How much all that is in the directory may take. This is the default.
  keep_free_mib: 1024      # How much of the disk stays free. This is the default. On Windows, nobody checks it.
limits:                    # What one run may use at most. These are the defaults. See "Limits" above.
  events: 1000000000
  time: 24h                # In real time, in whole seconds.
  memory_mib: 512          # Up to eight runs can need this at the same time.
```

A recording can get larger than its limit by what waits to be written, usually a few MiB, and if
several go on at once, this adds up for the total too. One that goes on
counts for the total with the most that it may take, so the next one may get less, or is refused once less than 1 MiB is
left. What the core may not read in the directory, such as `lost+found` on a disk of its own, does not count. The core never deletes a recording. If it is killed, those that went on stay without a `manifest.json`.

Files are found from the directory of the configuration. Both kinds of files with secrets should be readable only for you:

```sh
(umask 077 && openssl rand -hex 32 >token)
```

## Who can use it

**Whoever has the token can do everything that the API can do.** There are no roles.

- By default, only programs on the same machine reach it, and they need the token too, because others can use the same machine.
- It refuses to listen where other machines could reach it without TLS, because they could read the token on its way. It speaks TLS 1.3.
- A website could try to reach the core through your browser. So requests are refused if they come from a page of
  another origin, or ask for a name that is not in `names`. If you see `403`, use the address or add the name.
- It can fill the directory for recordings up to its limits, and then nobody can record until you delete some.
- No answer has a key of a phone. But the test keys of a simulation follow from its seed, which `GetRun` shows and
  a saved run contains. So never use
  them for anything else.

The core refuses more than 8 runs, 256 streams or 512 connections at the same time, scenarios with more than 10,000
phones, 200 gNBs, 50 steps that interfere with messages or nodes, or 200,000 things for phones to do, and more than 1000
changes of a run. What changes add counts too. Each round of a step that [repeats](scenarios.md#steps-that-repeat)
counts, also if it is not for phones, and so does each time that a phone or gNB with an
[average](scenarios.md#averages) is expected to come. A run in which more than 200,000 messages and timers wait fails, as one that goes
beyond its [own limits](#calls) does. `Hello` lists all limits of runs. What one phone does again and again by itself, such as a
`flood` with many `times`, counts once: it takes time, but the run ends at its limits.
All runs together can need about 4.5 GB: 512 MiB each, unless `limits` in the configuration says less, and what the program needs
itself. Recordings come on top: measurements stay in memory until the end, because their format wants all of a kind together, and up
to about 60 MiB of events can wait for the disk. A recording with 840 MB of measurements, from `measure_every: 1ms`, took about 200 MB, so with
the usual `size_limit_mib` eight of them can take about 2 GB. A run that failed keeps its memory until it is deleted. After that, the program does not give all of it back to the
system, but uses it for the next runs.
Besides that, calls together can hold about 64 MiB: their requests until they are answered, and the answers until the
clients have them. Beyond it, calls fail with `RESOURCE_EXHAUSTED` until others are done. A connection with only one such
call can still use 16 MiB more, so you can pause or delete a run while another program leaves many answers unread. Whoever
opens many connections for that can use up these too. A request can have 4 MiB, and a
connection 100 calls at once. A client has 60 seconds to send a request, and 60 to read the answer, or else its
connection ends. Only streams can take as long as they want. If many read the events of a large run at once, they share
the work of two threads for JSON, and other calls do not wait for them. Streams are not part of the 64 MiB. Each holds one
answer until its client reads it, and a connection over HTTP/2 can take more of it ahead. With the events of a large run,
256 clients that do not read took up to about 300 MB.
Refusals because of this limit are not part of it either, nor do they have to be read in time. But each connection can
have only 100 answers on their way, refusals included. 40,000 on 400 connections that read nothing took 130 MB.
A client that has not shown the token 10 seconds after it connected is disconnected. Others on the network can still keep
new clients out by opening connections all the time, so let only those reach the port who should.
