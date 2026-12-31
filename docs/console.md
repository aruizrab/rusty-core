# Web console

The console is a page that plays a run on a drawing of its network, message by message, and shows what happened to one phone and why.
The run comes from a core in the page itself, or from the files of a [recorded one](datasets.md) on your disk. Neither
leaves your computer.

**[Open it on our website](https://aruizrab.github.io/rusty-core/console/).** There is nothing to install. To change it, or to serve it
yourself, see [Work on the web console](../console/README.md#work-on-it).

## Open a run

- **On a core in the browser:** choose one of the ready scenarios, or [build a network](#build-a-network). The address
  can name a ready one, by its file in [`scenarios`](../scenarios): `console/?run=moving-phones` starts it at once, and again after a reload.
- **A recorded one:** choose its directory, or drop it on the page. It takes `events.parquet` if it is there, which is several times
  faster, and otherwise `events.jsonl`. A small example comes with the page.

A core in the browser runs only a little ahead of what you see, and waits when you pause. If the filters hide what it does, it goes on
until something happens that they show. *Run until* lets it run until that happens or the scenario ends. It gives the same events as `rusty-core sim` with the same scenario and version, which *About this
run* names. The strip next to the buttons ends where the core is now. The page forgets the run when you close it or open another. In a test, 910 phones with 760,000 events took 10 seconds until the
end. 3.7 million events need about 0.65 GB of memory while they are shown, and more for a moment when they are read. The core has its own [limits](browser.md) for the size of a scenario.

A recording can come from somebody you do not know. Whatever it says is shown as text and can start nothing, neither in the page nor on a
core. If it is damaged, or made to be too much for the page, a message says what is wrong with it: no name can have more than 1,000
characters, no part of a Parquet file more than 4 million rows, no run more than a million nodes or 100,000
different names of events, nothing that
is read at once more than a billion octets of text, and nothing may keep the browser busy for 60 seconds without getting further. If the table of events does not have the size that `manifest.json` says,
a note above the run says so.

## Build a network

Start with nothing or with a [scenario file](scenarios.md), or press *Change it* while a scenario is open. Drag gNBs, phones, groups and UPFs to
their places, or press their buttons. A phone uses the gNB that is next to it. Drop it onto another one to connect it there, unless there is a map. Choose something to change
its name, its gNBs or the number of phones, to say what it does and when, to let a gNB or UPF crash, or to remove it. Each UPF reaches all gNBs until you say in its card which ones. With the keys, Enter chooses what has the focus, and Shift with the arrow keys moves it.

The file is next to the drawing and changes with it. You can also write there, and what the drawing has no buttons for, such as lost messages, stays as it is, with your
comments. Only the lines that a change is about become different, and new ones get the indentation of the file. If that is not possible, such as in a file whose sections have different indentations, the whole file is written anew in one layout, with all its values and comments. A file that mixes line ends gets one kind of them. After each change, the core checks the file and
says at the line and on the drawing what is wrong. Above 500 phones it does that only when you run it. More than 100 parts, or more than
100,000 characters, are not drawn, and you can only change them in the file.

Where phones and most gNBs stand is only for your eyes and is not saved. If the file has the section [`radio`](scenarios.md#movement), the
drawing is a map: the places of gNBs, phones and groups are real ones in meters, and nobody draws a line from a phone to a gNB, because
the phones use the one that they hear best, which is not always the nearest. A dotted line shows where the phones of a group are, or where a phone moves. If something is drawn beside its place, because a gNB is there already
or the place is very far, such a line goes from the one to the other. A phone or group for which the file has no place
always hears the gNBs that the file names, and has lines to them, until you drag it to a place.
The start page keeps the last five networks that you changed. They are gone when you close the page, so save the file. The browser asks you before that.

## Play a run

The network is above, and the same events are below it as a list. At first both follow one phone. If something goes wrong, it is
the first that a fault strikes, or the whole network if no phone is struck.
A live run that meets its first fault later goes there when you look for a fault, unless you chose a phone yourself.
*Network* and *Messages* at the top give one of the two all the room.

- **Play** (or the space bar) shows one message after the other. In a simulation, they all take no time, so the console gives each
  the same time to be seen. If nothing happens for 0.1 seconds or more, it names the length and goes on.
  The slider next to it sets the speed, from a tenth to 20 times.
- **One step** on or back is also → and ←. The strip next to the buttons goes to any place, and the red marks above it say where
  a fault struck or a message got lost.
- **Run until** goes straight to what is chosen next to it, such as a fault, a lost message or a handover, and plays only that. Choose
  a mark on the canvas to run until its next message. If nothing like that comes, one click looks in the whole network, or
  without the filters if they hide something like that.
- **What glows** happens now. While nothing plays, the causes of the chosen event are lit, back to the first.
- **Many phones** of the same name, such as `meters-1` to `meters-900`, are one mark. Choose it to search in them. The phone
  that you follow has its own mark next to them. In a large network, gNBs are one mark too.
- **On a map** are all gNBs if the scenario has the section [`radio`](scenarios.md#movement), with a scale, and also the phones that report
  where they are. Those of a group are small circles, and one that you follow, or that does something now, has its name. Choose one to follow it.
  While nothing happens in the run, they go on their way. What is on the map cannot be dragged. A gNB too
  close to another to be drawn at its place stands beside it, with a dotted line to a point at the place. Groups, and phones that do not say where they are, stand in a box beside the map. Runs that a version without
  this recorded, and those with more than 40 gNBs, have no map.
- **The color around a gNB** is how strong it is on average: from -70 dBm, where it is strongest, to -120 dBm. It comes from a [statistical
  model](scenarios.md#movement) and not from the obstacles of this run, so a phone can hear a gNB much better or worse than its place suggests. Choose the
  phone to see what it reported. In a low window, the panel with that takes the place of the scale.
- **A handover** is a dashed line to the new gNB, from when the phone says that it hears that one better. The full line stays at
  the old gNB until the phone goes to the new one. Choose the phone to read from where to where it went, on which way and why, or what went wrong. *Show how*
  goes to its first message and lists only the messages of handovers. Of a group, only the phone that you follow and the one that does something
  now have the dashed line.
- **Choose a line** to open a window with the messages that went over it until now. It goes on with the playback. With a phone that you
  follow, it starts with the messages of that phone only, and *Only* and its name at the bottom shows those of all. Choose a message in it to see its content and why it was sent: the playback goes to it, and the
  window keeps the later ones in gray. Up to eight windows can be open, and one more closes the oldest. If you scroll up in one, it stays there until
  you scroll back to the end. On a phone, a window takes half of the screen,
  and a finger may land up to 22 px beside a line or the middle of a mark.
- **Save a window** with the button next to its name, to open its messages in [Wireshark](https://www.wireshark.org), up to 4 GB. What core functions ask
  each other is not encoded, so there is nothing to save. The addresses in the file are made up, because the table has none, but each has the name
  of its node. For whole interfaces as they would look on a network, ask the run for a [capture](datasets.md#capture).
- **⚡ on a line or a mark** says that faults struck there until now. Choose it to see the last one.
  If they struck at more than 64 places, those on lines are counted at the gNB.
- **A large network** can have more lines than anybody can read. Then those of the core stay, those of the most phones come next,
  and the canvas says how many it leaves out.
- **Words below a mark** are what a phone or gNB last said about itself. In a part of a run, they stay away until it says something.
- **Move** the canvas or a mark by dragging, or with Shift and the arrow keys. The wheel zooms, as do two fingers and the buttons at the right.
  The last of them puts everything back. A window moves by its title, by dragging or with the arrow keys, and Escape closes it. Its size changes by dragging its corner,
  or with Shift and the arrow keys on its title. Tab leads to the lines
  of the network, and the arrow keys from one to the next.

The canvas plays what the filters let through, and nothing else.

## Act on a run

A run on a core in the browser can be changed while you look at it. Choose a core function or a gNB on the canvas and press *Restart it now*: it
loses its state and starts again. *Cut its N2 now* lets a gNB lose its connection to the core. Or choose a line and press *Break it*, to lose, delay, damage or
repeat messages on it. These are the [faults](scenarios.md#faults) that a scenario can have too.

- **It happens at the moment that you see,** also if the core was further already. The run goes another way from there, and the playback goes
  to where a restart strikes. In a silence, it happens at the start of it. After the last moment of a run, nothing can be done any more.
- **A fault on a line** waits there for messages, as a ⚡ in a dashed circle, until its time is over or it has struck. It strikes the next message, all,
  or each with a chance, in one direction or both. It is about one node at each end or about all, so on the line of a group it also strikes the
  phones that are not in the group, and the window says so. A line between core functions has no octets to damage.
- **What you did** is below the playback. Choose something there to go to it. What follows from it has it as its first cause.
- **Undo** and *Redo*, or Ctrl+Z and Ctrl+Shift+Z, make the run as it was before, event by event. If you act before something that
  you did, that goes away with all that came later, and *Undo* brings it back.

For this, the core runs the scenario again up to that moment, as fast as it can. In a test with 96,000 events, that took up to a quarter of a second.
A recorded run cannot be changed.

**Save** writes a file with the scenario, everything that you did and where, up to the place that the core has got to. *Choose files* on the start page opens
it again, also on another computer, and the same version of the console gives the same events. More can be done after that place, but what is in the
file cannot be changed or undone. The file is a [snapshot](playing.md#save-and-restore), so `rusty-core restore` turns it into a
[dataset](datasets.md#runs-that-somebody-changed) with the program of the same version. It holds the seed of all test keys.

## Find your way

- **What is what** says what each part of the open network is called in full and what it does, and what the lines, colors and signs
  mean. The same is said about a part when you point at it, in the network or above the list, and when you choose it.
- **Phones** are on the left, with their messages and, after ⚡, the faults that struck these. Choose *Whole network* to see everything,
  also what is about no phone.
- **Each line** is an event. For a message, an arrow goes from its sender to its receiver. Arrows are dashed on `radio`, `xn` and `n6`, which share
  the color of `n1`, `n2` and `n3`. A lost message ends in a cross right before its receiver, and the rest of its way is faint. An arrow stands for the arrival too, unless
  the message arrives later, more than once or never.
- **An unreadable message** on `n1` is one that the table gives no name: usually because its header calls it encrypted, and
  otherwise because it is broken.
- **Silence** of a second or more is one line with its length. It also says how many events the filters hide in it.
- **Routine events** are hidden until you ask for them: heartbeats, measurements, positions, starts, timers that are
  set or cancelled, timers that are due anyway, and what a phone says about its signal while nothing follows from it.
- **Choose a line** to see why it happened. Each cause can be opened, back to the first. What comes again and again, such as a
  timer or a heartbeat, is one line, which can be opened too. Where a phone asked for another gNB, it says how strong the old one
  was then, and the new one when the phone first measured it there. If a timer ran out, it also names the message that
  was sent when the timer was set and never arrived, or the answer to it that got lost. With the list in focus, the arrow keys go
  from one line to the next.
- **About this run** has the hash of the scenario, the seed and the version, to [repeat the run](datasets.md#repeat-a-run).

If a recording of `run` has [gaps](run.md), the console does not say so yet
([#658](https://github.com/aruizrab/rusty-core/issues/658)). A message whose arrival is in a gap looks like a lost one.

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

Up to 4 million recorded events open at once. In a test, a run of 3.7 million took 4 seconds from Parquet and 13 from JSONL. For a larger one, the
console first asks for a part of it: a span of time, or some phones over the whole run. Both show
what the whole run would, also which phone and procedure an event belongs to. Some phones come with the causes of their events and what these
led to directly. Where something is outside of the open part, such as the arrival of a message, the details of an event say so.

For that, the console reads all of the run, which works for up to 16 million events. A larger run opens only as a span of time, and what
began before the span can lack its phone and procedure there. The console says so above the list. A timer that is set there and
runs out later can also stand under a phone although it is for a heartbeat or an N4 association, which only shows when it runs out.
