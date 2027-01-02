# 23. Contracts say what a phone may use, and what happens after that

Date: 2026-12-28. Status: accepted. Built in [#769](https://github.com/aruizrab/rusty-core/issues/769) and the other
issues of its milestone.

## Context

The maintainer wants [contracts](https://github.com/aruizrab/rusty-core/issues/768) as in real life: how fast a phone
may be, how important its traffic is, how much data it includes, and what comes then: slower, less important, paying,
or stopped.

Today every data session has the same rates, a policy changes them for a whole slice, and nothing enforces them.
Nobody counts what a phone used.

[ADR 20](0020-one-timeline.md) has the timeline, and [ADR 21](0021-phone-profiles.md) the profiles of phones, the
exact mix and the values that a phone draws. [ADR 22](0022-limits-and-congestion.md) limits cells, links and
functions, for everybody alike.

## Decision

**A profile says what a phone does, and a contract what the network lets it do.** `contracts` maps names to contracts,
and `contract` names one:

```yaml
contracts:
  basic:
    session_rate: {uplink: 10Mbps, downlink: 50Mbps}
    data: {included: 1GB, renews_every: 720h, then: {slow_down: {session_rate: {uplink: 128kbps, downlink: 1Mbps}}}}
  prepaid:
    data: {included: 100MB, then: {pay: {price: 0.01, per: 1MB, balance: 5}}}

groups:
  people:
    # and everything else that a group needs
    profile: resident
    contract: {basic: "80%", prepaid: "20%"}
```

- **`contract` is a name, a list for equal parts, or names with shares**, as `profile` is. The mix is exact in the
  same way, among the phones that this `contract` is for, in all groups together if it is in a profile, with random
  numbers of its own, so that no kind of phone gets the better contracts.
- **It stands with the phone, the group or a profile of the file, never in two of them for one phone**, as ADR 21 says
  for everything about the subscriber. A preset never has one.
- **`who` has the key `contract`**, which works like `profile` there. It means the contract that a phone has when the
  step chooses its phones.
- **Amounts, rates and prices can be a range or `one_of`**, which each phone draws once. If `used_before` is then more
  than `included`, it counts as all of it.
- **Without a contract, a phone is treated as today.** It may use all slices of the network, has the rates of today,
  and nothing counts what it uses.

### What belongs where

| Place | Says | Examples |
|---|---|---|
| Profile | What the device can do, wants and does | Traffic, sleep, `requested_slices` |
| Contract | What the subscriber may use | Rates, priority, data, slices, areas |
| Network | What holds for everybody | Which functions there are, limits of a slice |
| Timeline | What changes, and when | Another policy, more data |

**Where one of them forbids something, it is forbidden.** A phone gets a slice if it asks for it, its contract allows
it and the slice has room. Each function that limits a rate drops what is above its own, so the lowest one counts. A
rate or a priority can also be written in several places. Then the first of these counts that has this value:

1. a step `change_policy` that still holds for the phone. Of several, the one that began last for it, in the [order of
   steps](0020-one-timeline.md#when). One for a slice begins for all its phones and sessions at once, also for those
   that come later
2. what the contract says for the time after the included data or after a spending limit
3. the contract
4. the defaults of today

Each value is looked up alone, also `uplink` and `downlink` of a rate. So a step that only changes `five_qi` leaves
the rates as they are.

### Keys of a contract

| Key | Says | If absent |
|---|---|---|
| `session_rate` | The most of each data session, as `uplink` and `downlink` | 50 and 100 Mbit/s |
| `phone_rate` | The most of all its data sessions together | 1 Gbit/s each, which [#204](https://github.com/aruizrab/rusty-core/issues/204) brings |
| `slice_rate` | The most of its data sessions in one slice, by slice: `{"2": {downlink: 5Mbps}}` | No limit |
| `five_qi` | The kind of quality of the ordinary flow, by its number in 3GPP (5QI, TS 23.501 table 5.7.4-1), as in a policy: 9 is ordinary internet. Only one without a guaranteed rate (§5.7.2.7). `validate` refuses others, such as 1 for calls, which are for `flows` | 9 |
| `serving_priority` | Which traffic goes first when a cell is full, 1 to 127. **Lower goes first** | That of the 5QI |
| `admission_priority` | Whose data session or flow gets in first when there is no room, 1 to 15. **Lower gets in first**. It does not count for `phones` of a [cell](0022-limits-and-congestion.md#cells), because a gNB does not know it yet when a phone connects | 8 |
| `flows` | Flows of their own, by name, see below | One flow for everything |
| `slices` | The slices that it may use | All of the network |
| `data` | How much it includes and what comes then, see below | Nothing is counted |

What the names stand for in 3GPP: Session-AMBR and UE-AMBR (TS 23.501 §5.7.2.6), UE-Slice-MBR (§5.15.13), ARP priority
level (§5.7.2.2) and Priority Level (§5.7.3.3).

[#724](https://github.com/aruizrab/rusty-core/issues/724) adds priority users,
[#725](https://github.com/aruizrab/rusty-core/issues/725) the data networks that a phone may use, and
[#776](https://github.com/aruizrab/rusty-core/issues/776) areas, as `not_served_in` or `served_only_in` with tracking
areas. All three are keys of the contract.

`slice` of a group or profile says the same as `slices` with one entry, so it can't stand next to `contract`, and
`change_contract` is refused for such a phone. `requested_slices` can, because it is what the device asks for.

**A flow** is a part of a data session with a quality of its own. It carries some streams of the phone's
[traffic](0021-phone-profiles.md#traffic), and all else stays in the ordinary flow of the session:

```yaml
flows:
  call:
    streams: [voice]
    five_qi: 1
    guaranteed: {uplink: 64kbps, downlink: 64kbps}
    highest: {uplink: 128kbps, downlink: 128kbps}
```

| Key of a flow | Says | If absent |
|---|---|---|
| `streams` | The names of the streams that it carries. `validate` refuses one that no traffic in the file has | Required |
| `five_qi`, `serving_priority`, `admission_priority` | As in the contract | `five_qi` is required, the others are that of the 5QI and that of the contract |
| `guaranteed`, `highest` | What it gets also in a full cell, and the most that it may use. For a 5QI with a guaranteed rate, both are required, and for others, neither can be there | No guarantee |

- **It is in each data session that one of its streams uses.** The number of the session stands with the stream. A
  phone whose profile has no such stream, and that gets none by a step, does not get the flow.
- **A stream is in one flow.** `validate` refuses two in one contract, and if a policy adds another flow for it, that
  one counts.
- **A flow is there as long as its data session**, also while its streams are quiet. For a flow that only exists
  during a call, a step `change_policy` can have `flows`.
- **Real rules look at addresses and ports.** In the simulation, each stream has a port of its own at the host, and
  the rule is made from it.
- **When a cell has no room for a guaranteed rate**, the flow takes the place of others with a guaranteed rate and a
  higher `admission_priority`, the highest first. If that is not enough, it is refused, and nobody loses anything.
  3GPP lets an operator choose who may do that and who can lose a place (TS 23.501 §5.7.2.2). Here, all may and can.
  If the guaranteed rates of a phone in one slice are together more than its `slice_rate`, the gNB refuses what is too
  much even in an empty cell (§5.7.1.10). `validate` refuses a contract where that is certain.
- **`five_qi` and `serving_priority` of `slow_down` and `change_policy` change the ordinary flow**, not these. So
  `five_qi` there takes the same numbers as in the contract.
- **`session_rate` and `phone_rate` don't count flows with a guaranteed rate** (§5.7.2.6). `slice_rate` does.

### Who enforces a rate

| Rate | Who drops what is too much |
|---|---|
| `session_rate` | The UPF in both directions, and the phone for what it sends (TS 23.501 §5.7.1.8) |
| `phone_rate` | The gNB in both directions (§5.7.1.8) |
| `slice_rate` | The gNB in both directions (§5.7.1.10) |
| `highest` of a flow | The UPF, and the gNB (§5.7.1.8) |

- **Rates are enforced in a file that has `contracts`, or a step that sets a rate.** Then every phone, gNB and UPF
  keeps to all rates that it is told, as 3GPP wants, also to the defaults and also for phones without a contract. In
  other files nobody does, as today. So it is one switch for the whole run, and no node has to know where a rate comes
  from.
- **So a file without contracts gives the same bytes as before.** A step sets a rate with `session_rate`, `phone_rate`
  or `flows`, which are new keys, and the [old ones](#changes-during-a-run) are refused. So no file that worked before
  starts to drop packets by itself.
- **A gNB never gives a phone more than the `session_rate` of all its open sessions together**, even if `phone_rate`
  is higher (§5.7.2.6). So a contract with a high `phone_rate` mostly needs a `session_rate` too. `validate` says so
  if it is higher than what one session can have.
- **What is dropped is no fault.** It is a row `Dropped` of the kind `limit`, as for a full [cell or
  link](0022-limits-and-congestion.md#in-the-dataset), and names the rate, or says that the data is used up, and the
  row of the change that set it. There is no `Full` or `Free`, because nothing waits.
- **The row has the label of the change that it names**, if that has one: from a policy with `fault: true`, or because
  a fault took data away. When a policy is undone, new rows don't have its label any more, as with a wrong
  [limit](0022-limits-and-congestion.md#labels).
- **Of a message that stands for many packets, those that fit go on** and the rest is dropped and counted, [as
  there](0022-limits-and-congestion.md#one-message-for-many-packets).
- **A run with such a rate, or with data that can run out, succeeds as one with limits**: `expect` says what must be
  true.
- Nothing waits at a rate. Rates of sessions and phones are measured over two seconds (TS 24.501 §6.2.5.1.2, TS 23.501
  §5.7.2.6). So after a quiet time, as much as the rate allows in two seconds passes at once, and then only as much as
  the rate allows, however long it lasts. When a rate changes, what passed in the two seconds before counts as if it had
  taken as much time at the new one. 3GPP leaves open how to measure, and
  [#168](https://github.com/aruizrab/rusty-core/issues/168) chose this, because a strict sum over the last two seconds
  would stop a busy phone again and again for up to two seconds.

### Included data

| Key of `data` | Says | If absent |
|---|---|---|
| `included` | How much it may use before `then`, both directions together, as the UPF counts it | Required |
| `used_before` | How much of that is gone when the run starts, for a run that begins in the middle of a month. At most `included` | Nothing |
| `renews_every` | After this time, a new period begins with the full amount | Never |
| `first_renewal` | When that happens first, since the start of the run, or since the phone got this contract by a step. `random` is a time within one `renews_every`, drawn once by each phone | After one `renews_every` |
| `then` | `stop`, `{slow_down: …}` or `{pay: …}` | Required |

- **`slow_down`** has `session_rate`, `phone_rate`, `five_qi` or `serving_priority`, at least one of them. So it
  covers both slower and less important.
- **`stop`** drops all traffic of the phone. It stays registered and keeps its data sessions, so it notices only that
  nobody answers, and reacts as its profile says.
- **`pay`** charges what comes after the included data:

| Key of `pay` | Says | If absent |
|---|---|---|
| `price` | A plain number of at most six decimals, without a currency | Required |
| `per` | The amount that it buys. One that has begun costs the whole price | Required |
| `balance` | How much money there is | No limit, it is paid later |
| `when_empty` | `stop`, `let_pass`, or `{redirect: 192.0.2.1}`, which sends all its packets to this address, where one could buy more. It answers as every host does | `stop` |
| `spending_limit` | `{at: 3, slow_down: …}`: slower once this much was spent in the period, although there is money left. Without `renews_every`, the period is the whole run | None |

- **The amount is one for the whole phone**, over all its data sessions. 3GPP lets a PCF keep it for each data network
  and slice (TS 23.503 §6.2.1.7). One amount is what people know from their contracts.
- **A new period or added data undoes what came after the included data**, whatever it was. Neither fills up the
  balance.
- **Added data is never slowed down by a `spending_limit`.** When it is gone, the limit holds again, until the period
  ends.
- **What is paid for is counted for the whole phone.** The session that begins a new `per` pays for it, and the rest
  of it stays for what comes next, also in another session or period. What passes after the balance is empty, by
  `let_pass` or `redirect`, is counted and costs nothing.
- **An open data session changes at once.** A phone that sleeps learns it when it wakes, as with a policy today.

**A bit more than the included amount can get through.** The UPF reports when the amount is reached, and packets go on
until the new rule arrives. That is so in real networks, and the dataset shows how much it was. What is paid for is
granted in portions before it is used, so it can't be overdrawn, unless the CHF is silent and the contract lets the
phone go on. The CHF charges that when it hears of it, and the balance can then be below zero. It counts as empty, and
`add_money` first pays what is missing.

### Who does it

- **The PCF** does `slow_down` and `stop`: it lets the SMF report the use, subtracts it and decides anew at zero (TS
  23.503 §6.2.1.7).
- **The charging function (CHF)** does `pay`: it knows prices and balance and grants portions, also of the included
  data, which cost nothing. It tells the PCF when a spending limit is reached (TS 23.503 §6.1.3.17).
- **Neither appears by itself.** A file with `data` or `flows` in a contract needs `pcf: {}` in `network`, and with
  `pay` also `chf: {}`. `validate` says so.

```yaml
network:
  chf: {portion: 10MB, when_silent: {retry: 3, every: 5s, then: end_session}}
  nsacf: {slices: {"2": {phones: 100, sessions: 150}}}
```

- **`when_silent`** says what the SMF does if the CHF does not answer within 5 s: `end_session`, `go_on`, or to ask
  again first, so often and after so long, and `then` one of the two. If absent, `end_session`. TS 32.290 §5.5 has all
  of this, but only asking again before the end, not before going on. The defaults, also 10 MB for `portion`, are our
  own choice.
- **The CHF fails like every other function**, with `fail` and `restart`. It answers late with a `delay` on its link.
- **`nsacf`** counts how many phones and data sessions a slice has, and refuses more (TS 23.501 §5.15.11).

**What a restart loses.** Contracts, remaining data, balances, records and the policies that hold are kept, because
real functions have them in a database: TS 23.503 §6.2.1.7 says so for the remaining data once the last session has
ended, and for the rest it is our assumption. What the UPF had counted and not reported yet is lost with it, and so
are the portions that a CHF had granted. What was used of them is still charged when the SMF reports it.

### Changes during a run

| Step | Does |
|---|---|
| `{who: pcf, do: change_policy, phones: …, session_rate: …}` | Changes the keys that `slow_down` can have, for `phones`, for a `slice`, or for those phones in this slice. Also `flows`, which are added, or replace those with the same name. `phones` takes everything that `who` takes for phones. `phone_rate` can't stand with `slice`, because it is for all slices |
| `{who: anna, do: change_contract, contract: prepaid}` | The phone gets another contract from now on, with its full data and balance |
| `{who: anna, do: add_data, amount: 1GB}` | Somebody bought more. It is used before `then` applies, and lasts until the period ends |
| `{who: anna, do: use_up_data}` | The included data is gone now, so that a short run can show it. With `amount`, only so much of it. It does not count as used in the dataset, and a portion that was granted before can still be used |
| `{who: anna, do: renew_data}` | A new period begins now. Later ones keep their times |
| `{who: anna, do: add_money, amount: 5}` | The balance grows |

- **These words are about the subscription**, so they work for phones that are off too. But `validate` refuses the
  three about data if none of the phones can have a contract with `data`, and `add_money` if none can have one with
  `pay`.
- **`over`, `gap` and `stages` of `change_policy` spread the `phones`**, if there are any. So a wrong policy can reach
  1% first and then all.
- **`for` works with `change_policy` and `change_contract`.** The phone then has what it would have [without the
  step](0020-one-timeline.md#what). A contract that comes back has what was left of its data and money, and its
  periods went on meanwhile.
- **The periods of a new contract count from the change**, also its `first_renewal`.
- **`amount` can be a range**, which each phone draws for itself.
- **With another contract, open data sessions change at once.** One in a slice that the new contract does not have
  ends, and whether the phone opens another one is up to its profile.
- **`change_policy` can lift a slower rate, but not a `stop`.** Only a new period, `add_data`, `add_money` or another
  contract does.
- **They are no faults**, unless the step says `fault: true`, such as for a wrong policy.

`uplink` and `downlink` of a change of policy move into `session_rate`, and what
[#204](https://github.com/aruizrab/rusty-core/issues/204) calls `phone_limits` becomes `phone_rate` in this step. The
old keys are refused with a message that says what to write.

### What the recording says

- **Each change of a rate, a priority or a contract is a row with its reason**: the contract, included data used up, a
  new period, data added, a spending limit, no money, or a policy.
- **For each phone whose contract has `data`, and each of its sessions, a table says what was really used, what the
  core counted and what it cost.** The UPF counts before the gNB, so what the gNB drops or a handover loses is counted
  and not used. A lost report also shows as a difference, and its label names the fault. Data that `use_up_data` took
  away has a number of its own.
- **The table `phones` has the contract of each phone** and the values that it drew. The charging records of the CHF
  are a table of their own.

[#777](https://github.com/aruizrab/rusty-core/issues/777) decides the columns.

### Repeating a run

Counting and prices use whole numbers only: octets and millionths. What a phone draws comes from a hash of the seed,
its identity, the name of its contract and the key. Phones share the values of a contract in memory, and only one with
`data` has counters.

The PCF keeps all changes of policy that hold, in the order in which they came, and each change keeps its phones. If a
step spreads, each part that reaches phones at the same moment is a change of its own. When one begins or ends, the
PCF finds from them what counts for these phones now. For example, if a policy for a slice and one for ten phones
hold, there are two entries and ten identities, however many phones the slice has. So a phone that no change names
costs no memory. The PCF never sees names of a scenario: a step gives it permanent identities.

## Examples

These files are for after the milestone. Their numbers are our own assumptions.

| File | Shows |
|---|---|
| [`after-the-data.yaml`](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/adr/0023-examples/after-the-data.yaml) | Four phones watch the same video. After 1 GB, one gets slower, one less important, one pays, and one is stopped until it buys more |
| [`month-end.yaml`](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/adr/0023-examples/month-end.yaml) | The last hour of a month in a full cell: many use up their data, and get slower or go last, and the new period begins for everybody at once |
| [`company.yaml`](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/adr/0023-examples/company.yaml) | Contracts in profiles and in a mix, a flow for calls, a policy for a share of a group, and a charging function that fails |

## Changes to ADR 20, 21 and 22

Their texts and examples are adapted:

- [ADR 20](0020-one-timeline.md): the new words for phones, `contract` in `who`, `phones` and `session_rate` in
  `change_policy`, and `for` with `change_contract`.
- [ADR 21](0021-phone-profiles.md): `contract` is a key about the subscriber, and can't stand next to `slice`.
- [ADR 22](0022-limits-and-congestion.md): the exception for labels also holds for rates.

## Consequences

- A policy that sets a rate now also drops packets, without any contract. When `policy-changes.yaml` in `scenarios/`
  gets the new keys, its results change.
- Rates now change results: a phone with a low rate loses packets, and its app reacts. One contract in a file also
  makes the defaults hold for everybody else in it.
- A file with included data needs a PCF, and one with prices a CHF. That is one line each, and shows which functions
  the run has.
- Two amounts can hide in one phone: data that was added ends with the period, money does not.

## Left out

- **Invoices, taxes, currencies and links to billing systems**, as the goal says.
- **Presets for contracts.** Contracts differ by operator, so nothing about them is typical.
- **Flows that a phone asks for when a call begins.** Until then, flows are there from the start or come with a step.
- **Amounts for single apps**, such as music that does not count. A later key of a flow can add it.
- **Charging by time, or for signaling.** `per` could take a time later.
- **Contracts that several phones share**, such as a family.
- **Several levels of `slow_down`**, such as after 5 GB and again after 10 GB. `then` could take a list later.
- **Contracts in the command `run`.** Its phones are real, but the core could limit and count them in the same way. A
  later key can add them there.

## Alternatives

- **Rates in the profile.** Two phones that do the same can have different contracts, and one contract fits many kinds
  of phones.
- **Enforcing the default rates in every file.** Runs of today would change, although nobody asked for a limit.
- **Enforcing only the rates that the file writes.** Phone, gNB and UPF would need to know that from somewhere else
  than the messages, for each session and direction, and a phone that is told a limit must keep to it (TS 23.501
  §5.7.1.8).
- **A step for each phone when its data is gone.** Nobody knows the moment before the run.
- **The PCF and CHF appear when a contract needs them.** The file would not show which functions there are, and faults
  could name some that nobody sees.
- **One amount for each slice and data network**, as TS 23.503 describes. More exact for a test of a PCF, but the
  contract would need a list of amounts for a phone with several sessions.
