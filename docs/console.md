# Web console

The console is a page that shows what happened in a [recorded run](datasets.md): to one phone, message by message,
and why. It reads the files from your disk in the page itself and sends them nowhere. Later it will also
[show a live core](goals.md#a-live-core-runs-in-the-browser).

It is not published yet. To use it, you need [Node.js](https://nodejs.org) 22.18 or newer:

```sh
cd console
npm ci
npm run dev       # Serves it on http://127.0.0.1:8123/
```

Then choose the directory of a run, or drop it on the page. It takes `events.parquet` if it is there, which is several times
faster, and otherwise `events.jsonl`. A small example comes with the page.

## Find your way

- **Phones** are on the left, with their messages and, after ⚡, the faults that struck these. Choose *Whole network* to see everything,
  also what is about no phone.
- **Each line** is an event. For a message, an arrow goes from its sender to its receiver. Arrows are dashed on `radio`, `xn` and `n6`, which share
  the color of `n1`, `n2` and `n3`. A lost message ends in a cross halfway. An arrow stands for the arrival too, unless
  the message arrives later, more than once or never.
- **An unreadable message** on `n1` is one that the table gives no name: usually because its header calls it encrypted, and
  otherwise because it is broken.
- **Silence** of a second or more is one line with its length. It also says how many events the filters hide in it.
- **Routine events** are hidden until you ask for them: heartbeats, measurements, positions, starts, timers that are
  set or cancelled, timers that are due anyway, and what a phone says about its signal while nothing follows from it.
- **Choose a line** to see why it happened. Each cause can be opened, back to the first. If a timer ran out,
  it also names the message that was sent when the timer was set and never arrived. With the list in focus, the arrow keys go from one
  line to the next.
- **About this run** has the hash of the scenario, the seed and the version, to [repeat the run](datasets.md#repeat-a-run).

## What the console works out by itself

The table does not say two things, so the console derives them from the causes. They can be wrong where the table says too little. For example, the AMF
reports `PhoneReleased` with a number of its own, so after the link to a gNB is lost, that one shows only under *Whole network*.

- **Which phone an event is about.** Messages on the radio and events of a phone say it. Another event is about the phone
  that it led to, if it led to only one. Otherwise it is about the same phone as its cause. So what the core functions do for a
  phone is in its list too. What functions and gNBs agree on among themselves, such as N4 associations and heartbeats, is about no phone.
- **Which procedure it belongs to.** Some messages begin one, such as `RegistrationRequest`. What they cause for the same phone belongs
  to it until another one begins.

If radios outside took part, as with [`run`](run.md), the table does not name the phones, and only the whole network can be shown.

## Large runs

Up to 4 million events open at once. In a test, a run of 3.7 million took 4 seconds from Parquet and 13 from JSONL. For a larger one, the
console first asks for a part of it: a span of time, or some phones over the whole run. Both show
what the whole run would, also which phone and procedure an event belongs to. Some phones come with the causes of their events and what these
led to directly. Where something is outside of the open part, such as the arrival of a message, the details of an event say so.

For that, the console reads all of the run, which works for up to 16 million events. A larger run opens only as a span of time, and what
began before the span can lack its phone and procedure there. The console says so above the list.
