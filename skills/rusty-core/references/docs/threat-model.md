# Threat model

Who and what can influence Rusty Core, what an attacker could do with that, and what stands in the way.
Assessed on 2026-12-25 on commit `3a32cc6`, by reading the design and the code and by trying some of the
attacks. Changes since then updated the parts that they touch. On 2026-12-27, other agents on a more capable
model compared most of it with the code of commit `bc4df54`. Their reports on
[#471](https://github.com/aruizrab/rusty-core/issues/471) say what they did not check.
On the same day, all of it was read again with the command `run` in mind, before the first release with it. No outside
expert has checked it. Report a weakness [in private](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/SECURITY.md).

**The result:** most commands only simulate from a file, so there is little to attack. The most likely serious problem
for their users is an attack on how the program is built and published.

**The command [`run`](run.md) opens network ports**, by default only for the same machine. Its keys and random numbers do
not follow from a seed, a list says who may attach, what strangers make the core remember has a limit, and recordings
leave out permanent identities and packets by default. Phones reach real networks only if the configuration says so, and
then only public addresses. The most serious problem left is that nothing in the program proves who a gNB is or
encrypts what it sends
([#1034](https://github.com/aruizrab/rusty-core/issues/1034)), so whoever opens the ports to others has to put them into [IPsec](run.md#links-to-other-machines).
[Fuzzing](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/fuzzing.md) of the decoders, the AMF and the UPF makes it less likely that a malformed message stops the core,
but cannot rule it out.

**It is not made for a production network**, now or with these fixed. The [principles](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/principles.md#security) say which
risks we accept for that reason.

## What is worth protecting

| What | Where it is | If it gets out or is changed |
|---|---|---|
| Subscriber keys (K, OPc) and the private key of the home network | The UDM and the simulated SIMs, `keys.json` if a scenario asks for it, and the [key file](run.md#keys) of a core in real time | Today they are test keys that anyone with the scenario can compute. Configured keys would let someone be that subscriber or read their identity |
| Keys and right answers that follow from them, from CK and IK to K_gNB | UDM, AUSF, AMF, phone, gNB, messages under way, also between gNBs, and saved state | Someone can read and forge the messages of a phone |
| Identities, places and traffic of subscribers | AMF, SMF, UDM, UPF and every recording, most openly the event tables and `n1-decrypted.pcapng` | Harmless for simulated phones, personal data for real ones, which `run` [leaves out in part](run.md#what-a-recording-says-about-people) |
| The keys that [protect N2 and N3](run.md#links-to-other-machines): one of the authority, and one of each machine | `authority.key`, wherever the user made the certificates, and `/etc/swanctl` on the machines of the core and the gNBs. The program never sees them | With the first, anyone on the way can be a gNB or the core on every link, for ten years, until all machines get a new authority. With that of a machine, they can be that one for up to a year, or until its connection is taken out |
| The user's key for a provider of language models (planned) | The console, while the page is open, or longer if the user wants it | Someone else uses it, and the user pays |
| The truth of a recording | The run directory | Research and models rest on false data |
| The computer or cluster that runs the core | | Someone else controls it or makes it useless |
| The source, the releases and the maintainer's GitHub account | GitHub | Every user runs the attacker's code |

## Who acts

| Actor | Does | Trusted? |
|---|---|---|
| User | Writes or picks a scenario, runs it, shares the recording | Yes, with their own computer. Their files can come from others |
| Phone | Registers, opens data sessions, sends packets | No, not even after it has proved who it is |
| gNB | Attaches to the AMF, passes on messages, carries packets to the UPF | With the phones that it serves. It can also take over any other phone, by saying that it moved there ([see below](#the-network-of-the-core)) |
| Data network | Answers the packets of phones | No |
| Another user or program on the same machine | Sends to the ports of `run`, also when only this machine reaches them. Reads recordings of simulations, if the user's system lets others read new files | No. Only the user can open a recording of `run`, and `run` warns if others can read the file with keys. It does not warn that they can attach as a gNB by default, because nobody opened that |
| Another network (planned): another operator, 4G or voice | Serves our phones, or sends us theirs | No. It may act only for itself, after it proved who it is |
| Core function | Serves the other functions | Yes in one process. Between processes only after it proved who it is (planned) |
| Person or AI agent on the control API | Reads state, plays, changes, saves, forks and records runs | With the token, completely. A program that runs an agent can block tools, and [hide faults](control-api.md#hiding-the-truth-from-an-agent) from it that way |
| Provider of a language model (planned) | Answers the agent in the console, and gets everything that the agent reads | Only as far as the user who chose it trusts it. Its answers can be wrong or deceived |
| Other websites in the user's browser | Try to reach a core on the same computer | No |
| Maintainer | Directs, decides about 1.0 and what comes after | Yes |
| AI agent that develops | Writes, reviews, merges and publishes `0.x` with the maintainer's access | Within [GOVERNANCE.md](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/GOVERNANCE.md). It can be deceived |
| Contributor, and anyone who writes on GitHub | Proposes code and text | No, until it is reviewed |
| Dependencies, build tools and GitHub | Become part of what we ship, or make it | We have to trust them, and limit what each can reach |

[architecture.md](architecture.md) shows how the parts work together.

## Interfaces

### Today

| Interface | What goes in and out | Described in |
|---|---|---|
| Command line | `sim`, `batch`, `run`, `play`, `restore`, `fork`, `serve`, `call`, `validate`, `schema`; text and an exit code | [scenarios.md](scenarios.md#run), [run.md](run.md), [playing.md](playing.md), [control-api.md](control-api.md) |
| Scenario file | One YAML file, read whole and checked before anything runs | [scenarios.md](scenarios.md#format) |
| Run directory | New files with the rights that the user's system gives by default. Nothing is overwritten. `sim` and `batch` delete only what one of their processes left unfinished there under a name of their own, and with `--then-delete` what a program of the user took | [datasets.md](datasets.md) |
| Program of the user | Only if `batch --then` names one. It is started without a shell, with the user's rights and the path of a recording. No scenario or recording can name it | [scenarios.md](scenarios.md#a-program-of-your-own) |
| Saved runs | One JSON file, from `play`, the control API or the dataset of a run that somebody changed, which holds a scenario, what was added to its run and a place in it, but no state of nodes. It can come from anybody, and can do no more than a scenario. All test keys follow from the seed in it, so it is as secret as its scenario | [playing.md](playing.md#save-and-restore) |
| N1, N2, N3, N4, N6 and Xn of `sim`, also the tunnels between gNBs | Real messages, but only between simulated nodes in one process. No socket is opened | [architecture.md](architecture.md#rules) |
| N2 (SCTP 38412) and N3 (UDP 2152) | Only `run` opens them, on Linux. Whoever reaches the ports can send to them, or only the gNBs on a list. Without a configured address, that is only the same machine | [run.md](run.md) |
| Configuration and keys of `run` | Two YAML files, read whole and checked before a socket opens. It warns if others can read the keys | [run.md](run.md#configuration) |
| N6 to real networks | Only in `run`, and only if the configuration opens it. Pings, UDP and TCP of phones, from ordinary sockets of the program, or all their IPv4 packets through a TUN device that somebody made for it | [run.md](run.md#real-networks) |
| Control API: gRPC and REST on one TCP port, 5117 by default | Only while `serve` runs. Calls to create, play, change, save, restore, record and read simulated runs. Whoever reaches the port can send to it, but only holders of the token get an answer to a call. Without a configuration, only the same machine reaches it, and elsewhere it needs TLS | [control-api.md](control-api.md) |
| Recordings of `serve` | Only if its configuration names a directory. Callers say when to record, but neither where nor under which name, and cannot read, change or delete a file | [control-api.md](control-api.md#configuration) |
| Configuration, token and TLS key of `serve` | Files, read before a socket opens. It warns if others can read the token or the key | [control-api.md](control-api.md#configuration) |
| The command `call` | A client of the control API. It takes the token only from a file, sends it without TLS only to the same machine, and trusts only the certificates that it is given. What a core answers cannot steer the terminal | [control-api.md](control-api.md#command-line) |
| Measurements for Prometheus (TCP 9464) | Only in `run`, and only if the configuration opens it. Whoever reaches the port can read them, by default only the same machine. `run` warns if others can | [run.md](run.md#prometheus) |
| Recordings opened in the [console](console.md) | Files that the user chose, read in the page. Whoever made the recording can write anything into them | [console.md](console.md) |
| [Skill for AI agents](ai-agents.md) | Text that an agent of the user obeys, with the rights that the user gave it. In the repository and in the archives of releases after v0.3.0 | [ai-agents.md](ai-agents.md) |
| Release files | Signed programs for Linux, published since v0.2.0 | [README.md](../README.md#download-and-verify) |
| Install script | Runs on the user's computer straight from `main`, downloads a release and writes to the home directory | [install.md](install.md) |
| Core in the [console](console.md) | The page runs scenarios that the user writes or picks, inside the browser's sandbox. A link can start only those that come with the page. The core has no network access, so a scenario cannot reach another server | [console.md](console.md) |
| Core on the landing page | The page runs only its own scenario, with faults that the visitor picks, inside the browser's sandbox. It has no way to reach another server: its content security policy forbids it. That does not hold for the worker with the core, but the core for a page has no network access | [landing-page.md](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/landing-page.md) |
| Container image | Published with each release after v0.2.0, for `linux/amd64` and `linux/arm64`, with the signed programs of that release. It has no shell, runs as a normal user and can use only `NET_RAW`. The keys in `deploy` are public, for simulators on the same machine | [container.md](container.md) |

### Planned

| Interface | Milestone | Who can send to it | Protection |
|---|---|---|---|
| MCP, for AI agents | AI agents operate the core | Agents, and texts that they read | The token, and text from the network is marked as untrusted ([#194](https://github.com/aruizrab/rusty-core/issues/194)). Whoever runs the agent can block tools |
| The agent in the console | An agent helps in the console | The provider of the language model, and texts that the agent reads | The user's key goes only to the provider, and the user sees each action and can stop it ([#792](https://github.com/aruizrab/rusty-core/issues/792), [#793](https://github.com/aruizrab/rusty-core/issues/793)) |
| Calls between functions (HTTP/2) and N4 (UDP 8805) | The core runs on a Kubernetes cluster | Whoever reaches the port | TLS and tokens for the calls ([#209](https://github.com/aruizrab/rusty-core/issues/209), [#114](https://github.com/aruizrab/rusty-core/issues/114)), the network for N4 ([#301](https://github.com/aruizrab/rusty-core/issues/301)) |
| Console and API of a cluster | The core runs on a Kubernetes cluster | Whoever reaches the gateway | Sign-in ([#72](https://github.com/aruizrab/rusty-core/issues/72)) |
| Helm chart | The core runs on a Kubernetes cluster | Whoever installs it | Network policies ([#301](https://github.com/aruizrab/rusty-core/issues/301)), and a list of the cluster policies that it needs ([#210](https://github.com/aruizrab/rusty-core/issues/210)) |
| N2 relay, SCTP on one side and TCP on the other | The core runs on a Kubernetes cluster | Radios, and whoever reaches the port | Encryption, and both ends prove who they are ([#189](https://github.com/aruizrab/rusty-core/issues/189)) |
| Kubernetes operator | The core runs on a Kubernetes cluster | Whoever may change its resources in the cluster | No rights on the node, and the least that work in the cluster ([#188](https://github.com/aruizrab/rusty-core/issues/188)) |
| NWDAF subscriptions | The core analyses its own data | Core functions | As for the other calls between functions ([#187](https://github.com/aruizrab/rusty-core/issues/187), [#209](https://github.com/aruizrab/rusty-core/issues/209)) |
| Recordings from anywhere, for the checker | Recordings are checked against the 3GPP rules | Whoever made the file | Limits, fuzz tests, and a report without keys ([#754](https://github.com/aruizrab/rusty-core/issues/754)) |
| Roaming: calls (N32) and user packets (N9) between operators | Phones roam into other networks | Networks of other operators, and those between them | Both ends prove who they are, encryption, and filters at the edge ([#286](https://github.com/aruizrab/rusty-core/issues/286)) |
| A 4G network, through N26 to its MME | Phones move between 5G and 4G | The 4G network, and whoever reaches the port | Decided when it is built ([#288](https://github.com/aruizrab/rusty-core/issues/288)) |
| Voice, if an existing IMS is attached | Phones call and text each other | The IMS, and whoever reaches the port | Decided when it is built ([#287](https://github.com/aruizrab/rusty-core/issues/287)) |

## Threats

*Likely* and *damage* are judgments, not measurements. A threat is **serious** if one of them is high and the
other at least medium. The rating is for the version in which the interface arrives, without what is still
missing.

### Files from strangers

| Threat | Likely | Damage | What stands in the way | Missing |
|---|---|---|---|---|
| A scenario crashes the program or takes over the computer | Low | High | No `unsafe` code of ours. The parser refuses unknown keys, custom tags and merged keys. Names cannot hold a path or control characters, and errors show control characters as text. Files with 2 million open brackets and 200 MB of comment were refused within a second | Fuzzing: [#83](https://github.com/aruizrab/rusty-core/issues/83) |
| A valid scenario runs forever or fills the memory or the disk | High | Low on the command line, medium on the API | On the API, every run has [limits](control-api.md#calls) of phones, events, real time, memory and what waits, and its recording has one too. A run that goes beyond them ends, and the others go on. On the command line, [options](scenarios.md#limits) set them, and without these the user stops it. The memory is an estimate: runs that filled limits of 32 MiB to 1 GiB with packets, signaling, phones or their streams of traffic took at most 40 MiB more | |
| A recording from a stranger runs a script in the console | Medium | **High** | The page shows what it reads as text only, which CI checks, and a [policy](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/console/src/index.html) forbids scripts that are not its own and requests to other servers, also in the worker that reads the recording. A broken table, and one made to freeze the page, ends in a message. Tests open runs with markup and scripts in every name in a browser, and hundreds of damaged tables. A run cannot start an action on a core | |
| A recording was changed to mislead | Low | Medium | `manifest.json` has a checksum of each file. That finds damage, not forgery, but anyone can repeat a simulation and compare | |
| A recording harms Wireshark or another tool | Low | Medium | Not in our hands. Keep the tool up to date | |

### Phones

| Threat | Likely | Damage | What stands in the way | Missing |
|---|---|---|---|---|
| A malformed message stops the core | High | **High** | Decoders return errors, set limits before they reserve memory and are [fuzzed](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/fuzzing.md) on each pull request and for hours every night. So are the AMF on N2 and the UPF on N3 and N4, in the middle of a run with phones, which also shows whether they remember too much after a flood on N2 or N3. Scenarios can send damaged and random messages | |
| A phone claims to be another one | Medium | **High** | 5G-AKA or EAP-AKA'. A new connection replaces the old one only after the phone has proved who it is. Answers are compared in constant time. A phone that arrives at a gNB after a handover shows that it has the key for that gNB, and one that does not have it changes nothing | |
| Someone changes or repeats the signaling of a phone | Medium | **High** | Integrity protection is always on (128-NIA2), a count is accepted once, and new keys come before the counts run out (TS 33.501 §6.4.3.2, TS 24.501 §4.4.3.5) | Other algorithms: **[#41](https://github.com/aruizrab/rusty-core/issues/41)** |
| Someone reads or changes what a phone sends and receives over the radio | Medium | **High** | The SMF tells gNBs to encrypt it and to protect it against changes, and corrects a gNB to which another one said something else (TS 33.501 §6.6.1). `run` can [ask for less](run.md#configuration). The core has to believe what a gNB says that it does | |
| Someone follows a phone by its identity | Medium | Medium | SUCI with both profiles, on by default. Temporary identities are random and change with each registration (TS 33.501 §6.12.2 and §6.12.3) | In `run`, they come from the operating system |
| Phones flood the core with registrations | High | **High** | Every wait ends after a time, and up to 32 messages wait for a phone. In `run`, phones that did not prove who they are have a [limit](run.md#who-may-attach), at each gNB and in total. Beyond it, only phones that the core knows can connect. So a flood through one gNB cannot fill the memory, but keeps new phones there out | **[#115](https://github.com/aruizrab/rusty-core/issues/115)** |
| A phone sends packets with the address of another | Medium | Medium | The rules of the SMF accept only its own address from its tunnel | |
| A phone reaches the host, the cluster or cloud metadata through N6 | High | **High** | By default there is only a simulated host. If the configuration opens real networks, `run` warns, and phones reach only public addresses. [Special ranges, the addresses of the machine](run.md#real-networks) and those of listed gNBs need an entry of their own, and the port of GTP-U is closed everywhere, so that no phone can write into the tunnel of another. With a TUN device, the program checks each packet too, and drops those with IPv4 options, which could name a way through closed hosts. A public address that leads back to the user's network is not recognized | |
| Phones use up the sockets of the machine | Medium | Medium | With sockets, a phone has at most 64 conversations in all of its data sessions together, and all phones have 512. If there are too many, the phone with the most gives one up. What waits in a TCP connection has a limit, and then its sender has to wait. With a TUN device, all of them share [a table of the kernel](run.md#a-tun-device) with the machine, and one phone can fill it | |
| Somebody outside sends packets to a phone | Medium | Low | With sockets, only the host that the phone wrote to can answer, and only to the same port. With a TUN device, every host that routes the addresses of phones to the machine can write to them, also one that is closed to them. Only a firewall on the machine can [restrict that](run.md#a-tun-device) | |
| A phone attacks others on the internet, in the name of the machine | Medium | Medium | Nobody gets there without the key of a subscriber, or the place of a gNB: whoever may attach as one can take over a connected phone ([see below](#the-network-of-the-core)) and send as that phone. Whoever can forge the address of a gNB also has to guess the number of a tunnel. The volume has no limit | |

### The network of the core

| Threat | Likely | Damage | What stands in the way | Missing |
|---|---|---|---|---|
| Someone predicts keys, challenges or temporary identities from the seed | High | **High** | Harmless in `sim`, where it is intended. `run` takes random numbers from the operating system and keys from a file, and has no seed. The type of its scheduler does not allow another source | |
| Someone opens many connections on N2 | Medium | Medium | There are at most 1024, and fewer accepted gNBs. Each can fill its buffers, which are 1.25 MiB, so all together can take more than a gigabyte. If answers for a gNB that takes nothing pile up, its connection ends at about 4 MiB. If there are 64 MiB for all, the one ends for which most is waiting, which can be a working gNB with a large burst (#504). Without a list of gNBs, whoever sets up as many as are accepted, 256 by default, keeps the others out | |
| A stranger attaches as a gNB and gets the K_gNB of phones | Medium | **High** | Without configured addresses, only the same machine reaches the core, and it warns if others can attach. A [list](run.md#who-may-attach) limits addresses and identities. An identity in use is refused, and so are numbers of another gNB's phones, except in a Path Switch Request: with it, any accepted gNB can say that a phone moved there. Then it gets the packets for the phone and a key for its next move, and the phone loses its connection. The numbers count up, so they are easy to guess, and TS 38.413 has nothing against this. Nothing proves who a gNB is: one on the list can take the identity of another that is not connected, and an address can be forged unless [IPsec](run.md#links-to-other-machines) protects it. The program warns until the configuration says that something protects the links | DTLS: **[#1034](https://github.com/aruizrab/rusty-core/issues/1034)** |
| Someone injects packets into tunnels, or closes them | Medium | **High** | Tunnel numbers are random. In `run`, the UPF drops packets that do not come from the address of the phone's gNB, or during a handover from that of the next one. They wait up to a second, in case the phone is just moving there, at most 32 for each phone and 1024 in total. A stranger can use up these places, and then a phone that moves loses its first packets. Nothing on N3 closes a tunnel. The UPF says only to a gNB with a data session that a tunnel does not exist, so nobody else can find the others by its answers. This deviates from TS 29.281 §7.3.1, which wants that for every sender. An address over UDP is easy to forge, unless [IPsec](run.md#links-to-other-machines) protects it, which [stays outside of the program](adr/0025-protected-links.md) | |
| Someone floods N3 | Medium | Medium | What waits for the core has a limit, so the memory does too. Each packet, also for a tunnel that does not exist, is written to the recording if there is one. The recording ends at a [size](run.md#configuration), 10 GiB if the configuration does not say another. At most 100 lines in a second are printed about each function of the core, and about everyone who sends on N3 together. The rest is counted. That is still some gigabytes in a day of flood, if a file or a journal keeps it all. With a list of gNBs, packets from other addresses are only counted, but an address is easy to forge | |
| A data network sends to many phones that nobody can reach | Medium | Medium | The UPF keeps at most 32 messages for each session, and 64 MiB for all of them. What does not fit is dropped, so while someone fills this, other phones that wake up miss their first packets | |
| A phone makes the simulated host send without end | Medium | Medium | In simulations, a phone can order a stream of [traffic](scenarios.md#traffic) that the host then begins by itself. In `run`, the host takes no such orders, because each takes memory and time for as long as it says. An answer to test traffic has at most 10,000 packets, and only comes when a phone asks again | |
| A gNB makes the UPF flood somebody with the packets of a phone | Medium | Medium | They never go to the N3 address of the core or to several machines at once, and to 127.0.0.1 only if N3 is on such an address itself. With a list, only to those on it. The same holds for packets that it passes on to the next gNB in a handover. Without a list, a gNB can name the address of a stranger, as in any 5G core | |
| Someone reads N2, N3 or N4 | Medium | **High** | Nothing in the program. It warns at the start if N2 or N3 leaves the machine, until the configuration says that something protects them. TS 33.501 §9.2, §9.3 and §9.9 ask for IPsec, unless the place is physically secure. [run.md](run.md#links-to-other-machines) shows how to set it up for N2 and N3 with strongSwan, which is tested for every pull request. DTLS, which N2 should offer too, [comes later](adr/0025-protected-links.md). N4 stays in one process | **[#301](https://github.com/aruizrab/rusty-core/issues/301)**, **[#1034](https://github.com/aruizrab/rusty-core/issues/1034)** |
| A stranger controls the UPF over N4 | Medium | **High** | The UPF accepts only SMFs from its configuration, and each only for its own sessions. An address over UDP is easy to forge | **[#301](https://github.com/aruizrab/rusty-core/issues/301)** |
| A stranger calls a function, for example to get authentication vectors | Medium | **High** | Functions are in one process. The AUSF and the UDM answer everyone in it | **[#209](https://github.com/aruizrab/rusty-core/issues/209)**, **[#114](https://github.com/aruizrab/rusty-core/issues/114)** |
| Another operator's network asks for data of subscribers that are not there, or claims to be a third one | Medium | **High** | Not built yet. TS 33.501 §5.9.3.2 asks the edge to check who sends, and to limit how much | **[#286](https://github.com/aruizrab/rusty-core/issues/286)** |
| Someone reads or forges what the core exchanges with a 4G network or an IMS | Medium | **High** | Not built yet. TS 33.501 §9.5 asks for protection, unless the place is physically secure | **[#288](https://github.com/aruizrab/rusty-core/issues/288)**, **[#287](https://github.com/aruizrab/rusty-core/issues/287)** |
| SCTP is flooded or its packets forged | Medium | Medium | Only `run` opens it. In our own SCTP a stranger costs no memory until it returns a signed cookie, and everything a peer can make us keep or send for one packet has a limit. Fuzzed on each pull request. The code that opens the sockets stops reading while too much waits for the core, and with the kernel's SCTP a slow peer has a buffer of its own. For a normal user, the right to open raw sockets is in effect only while they are opened, but everybody who may start the program file [has it with this program](sctp.md#what-each-kind-of-cluster-needs). Whoever can read the packets can forge them | |
| One gNB or phone keeps the core so busy that the others have to wait | Medium | Medium | One thread runs the whole core, and what gNBs send on N2 waits in one line. No message is lost and the memory has a limit, but nobody gets a fair share. A list of gNBs decides who can do this on N2 | |
| Someone reads the measurements, or keeps Prometheus from getting them | Medium | Low | They hold numbers and slices, but no identities. The program answers 16 at a time, for at most 5 seconds each, and takes only 8 KiB from each before its answer and 8 KiB after it. So a flood keeps others out, but costs little. A website in a browser on the same machine could read them if it makes its name lead there | |

### The control API, browsers and agents

| Threat | Likely | Damage | What stands in the way | Missing |
|---|---|---|---|---|
| Someone on the network, or another user of the computer, reads identities and traffic or operates the core | High | **High** | [Every call needs a token](control-api.md#who-can-use-it), compared in constant time. By default it has 256 random bits, and is only in the output of the program. A test goes through all calls of the definition without it. Other machines reach the core only with TLS 1.3. Whoever sees the terminal or the memory of the user has the token | |
| A website drives the core on the user's computer | Medium | **High** | It does not have the token. Even with it, requests from pages of other origins are refused, and those for a name that is not configured, which is how a website pretends that the core is a part of it | **[#61](https://github.com/aruizrab/rusty-core/issues/61)** for the console |
| Someone uses up the core through the API | Medium | Medium | Without the token: 512 connections, each for 10 seconds. Whoever opens new ones all the time keeps clients out, but does not stop the runs. With it: limits of runs, and for each of them of phones, events, real time and memory, limits of streams, and of what all requests and answers together hold, with some room left for connections that have one call, and long work is cut into short pieces or has threads of its own. [All runs together](control-api.md#who-can-use-it) can need about 4.5 GB, and their recordings about 2 GB more, or less if the configuration says so | |
| Someone fills the disk through the API | Medium | Medium | Only with the token, and only where the user configured recordings. Each has a limit, and so have all in the directory together, also from earlier starts. Some of the disk stays free, except on Windows. Whoever has the token can use up the limit, so that nobody can record until the user deletes some. The runs go on | |
| Text from the network, such as the name of a node, gives orders to an AI agent | High | **High** | Not built yet. An agent has the whole API, unless the program that runs it blocks tools | **[#194](https://github.com/aruizrab/rusty-core/issues/194)**, **[#793](https://github.com/aruizrab/rusty-core/issues/793)** |
| The [skill for AI agents](ai-agents.md) makes an agent harm its user, because somebody slipped an order into it or into the documentation that it carries | Low | **High** | It is only text, and has no script. Its text is reviewed like code, and the published folder is made by a script: CI fails if it differs from that of its release. It asks agents to verify downloads, never to use root, and to treat what is in a recording as data. Nothing enforces that but the settings of the agent. A copy from elsewhere can say anything | |
| The agent in the console sends identities, places or traffic of real subscribers to the provider of its language model | Medium | **High** | Not built yet. The console will say what goes there before the first message, and only the user can start the agent | **[#792](https://github.com/aruizrab/rusty-core/issues/792)** |
| The key of a language model provider leaks from the console | Medium | Medium | Not built yet | **[#792](https://github.com/aruizrab/rusty-core/issues/792)** |
| Someone hides what they did | Low | Low | Not built yet. Actions become events of the dataset, but a caller says itself who it is, and whoever has the files can change them. We accept that | [#182](https://github.com/aruizrab/rusty-core/issues/182), [#184](https://github.com/aruizrab/rusty-core/issues/184) |
| A snapshot from a stranger crashes the core | Low | Medium | It is replayed from its scenario, and refused if another build made it or if it does not lead to the state whose hash it has | [#51](https://github.com/aruizrab/rusty-core/issues/51) |

### Keys and personal data

| Threat | Likely | Damage | What stands in the way | Missing |
|---|---|---|---|---|
| Configured keys end up in output, a recording or the API | Medium | **High** | They are in a [file of their own](run.md#keys), whose errors never repeat what it says. Key types cannot be written by accident: `Debug` hides them and they do not serialize without an explicit choice. Whoever watches a run gets messages without keys, and tests search recordings for them. Export is off by default and covers only generated keys. `run` cannot export any | |
| Keys stay in memory or in a crash dump | Low | Medium | Keys are erased when dropped. Copies on the stack can remain, and of the text of a file with keys also on the heap | |
| Someone learns a key from how long an operation takes | Low | **High** | Comparisons in constant time, and AES and elliptic curves from the RustCrypto and dalek libraries. We did not measure it | |
| A shared recording exposes real subscribers | Medium | **High** | `run` replaces permanent identities and leaves out the packets of phones, unless the configuration asks for them. It says at the start what the recording will show. Tests search all files for a configured identity. Places, times and temporary identities [remain](run.md#what-a-recording-says-about-people), so a recording is not anonymous | |

### Source, build and releases

| Threat | Likely | Damage | What stands in the way | Missing |
|---|---|---|---|---|
| A dependency or build tool turns hostile | Medium | **High** | Dependencies come only from crates.io, and from npm for the console, locked with checksums. Routine updates wait seven days. Known holes fail CI, and so do withdrawn versions of crates. Actions are pinned by commit. The job that builds can neither sign nor write | |
| A package from npm attacks whoever builds the console, or gets into its page | Medium | **High** | There are few, and CI checks each one: the file that npm has for its name and version, at least seven days old, and without a known hole. None runs code while it is installed, but those that build and test the console run then, with the rights of whoever does it. In the page, a [policy](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/console/src/index.html) lets it load only its own files and blocks ordinary requests to other places. That slows hostile code down but does not stop it: WebRTC, for example, still gets out | |
| The code of a dependency uses the maintainer's access while an agent builds or tests | Low | **High** | Routine updates wait seven days. A new or updated dependency [runs first](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/dependencies.md) in CI or in a script that gives it no network and no access tokens. Agents do not run pull requests from forks and from Dependabot. Code that waits for a later run without the script still gets through | |
| Text on GitHub deceives an AI agent, which has the maintainer's access | High | **High** | Agents treat text from others as information, not orders ([AGENTS.md](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/AGENTS.md)). A review counts only from the maintainer's account, pull requests from forks wait for the maintainer, and agents publish only `0.x`. GitHub cannot enforce the last three | |
| Somebody uses a fault that the nightly fuzzing found, before it is fixed | Low | Medium | The issue holds the input and the panic only [encrypted](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/fuzzing.md#when-something-was-found), and the log does not name the target. That there is a fault is public, and so is everything needed to look for it. The key is in the files of the maintainer's project, and opens nothing else | |
| An agent merges a mistake or a hidden weakness | Medium | **High** | An agent with no part in the work [reviews each change](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/review.md), but for the core, security and design usually on the author's model, so it may share its blind spots. GitHub demands that CI passes, which includes short fuzzing. The review and CodeQL are rules that agents follow | |
| Someone takes over the maintainer's account | Low | **High** | Nobody can push to `main` without a pull request and passing checks. Published releases cannot be changed. An owner of the account can still switch both off | |
| A pull request steals a secret or poisons a release | Medium | **High** | The repository has no stored secrets. Forks get a token that can only read, and a release uses no cache | |
| Something unreviewed gets into a release | Low | **High** | A release commit changes only the version, also in the pages that say how to get it, the changelog and the skill made from the documentation, and a check with the scripts of `main` makes it again and compares. If a person or an agent pushes to it, a workflow of `main` closes it. A release comes only from [a branch of its own](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/releasing.md#make-a-release), which can have only exact picks of commits that landed on `main`, each through a merged pull request, which scripts of `main` check before anything of it runs and before it is signed. The pull request that brings it back to `main` is made again and compared too. CI must have passed on the code. The job that makes it has the token of its run, no stored secret. Only a run of the release workflow on `main` makes files that pass the check in the readme. It refuses a tag whose commit does not come from such a branch, or for a candidate from `main`, before anything of that commit runs. Agents may publish `0.x` after [a tested candidate](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/GOVERNANCE.md#merging) and the same comparison before they approve its checks, and nobody else looks at the release then. What is in it was reviewed when it landed. An agent could also break these rules, because its access is the maintainer's | |
| A download was replaced | Low | **High** | Each file has signed provenance, which [the readme](../README.md#download-and-verify) shows how to check. The [container image](container.md#verify) has it too. Nobody is forced to. The [install script](install.md#what-is-checked) checks it by itself where the GitHub CLI is signed in, and says so where it cannot | |

## What remains

Nothing is planned against these, so far:

- **A workflow on another branch.** Someone with write access can add a workflow that pushes to the release pull
  request. The workflow that closes it does not start for such a push. Its checks still wait for an approval, and
  the changed files show in it.
- **A release branch that we did not make.** Someone with write access can create `release/<version>` with any commits and
  workflows, as with any other branch. It can hold back every release until somebody deletes it. Nothing of it is signed,
  because the scripts of `main` look at each of its commits.
- **A release that we did not make.** Someone with write access can push a version tag with a workflow of its own, and
  publish other files on the releases page, or another container image under our name. They fail the checks that the
  readme and [container.md](container.md#verify) show, but files do not fail the one that the readme of v0.2.0 shows,
  and not everybody checks.
- **An old release under a new name.** The check in the readme says that a file was made from `main`, not which release it
  is, so older files with known holes pass under a new name. `rusty-core --version` shows what they are. Someone with
  write access can also tag a candidate on any commit of `main` since the last release, and choose the number after
  `-rc.`. Its code was reviewed and passed CI, but lacks later fixes, and it is signed as a candidate. An older
  commit is refused. A made-up tag of an official version stops every release until somebody deletes it.
- **One person and one account.** No second person approves anything, and agents share the account. The
  account should have two-factor authentication with a passkey or hardware key.
- **Reviewers of the same kind.** Agents can share a blind spot. No outside audit is planned.
- **A hostile dependency could change a release while it is built.** The signature says where a file was built,
  not that the code is good. We have not tried whether two builds give the same file, which would help to notice.

## Keeping this current

A pull request that adds an interface or an actor, or that moves a secret, updates this file. Before each
release, someone reads it again and changes the date above.
