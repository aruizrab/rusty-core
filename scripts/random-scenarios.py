#!/usr/bin/env python3
"""Look for correct runs that the program calls wrong, with random scenarios that aim at the worst moments.

    random-scenarios.py PROGRAM [--first 0] [--count 500] [--before PROGRAM]
                        [--step "who: west, do: weaken, by: 40, for: 5s"]...

Each scenario has one phone, often one that moves, sleeps or has traffic, and links with short delays. The script runs
it, picks a moment at which the phone or a gNB did something, and gives the phone an order right then. It does that up
to three times. Most bugs that reviews found late were of this kind: an order that meets what goes on already.

CI runs the first 500. It reports a run that

- panics, does not end, or ends with an error;
- fails although no fault is in it, and does not fail without the delays. Short delays change no outcome. What fails
  without them too is only counted, because known bugs do that. With --before, such as a build of `main`, it is
  reported if it does not fail there, and what fails there too is not.

For each kind of failure it prints the smallest scenario that it found. The same numbers give the same scenarios.

--step adds a step that may come in place of an order, for example a new one, and can be given several times. A run with a
fault in it never fails, so then only the first point counts. Whoever adds an order for phones adds it to ORDERS.
"""

import argparse
import collections
import concurrent.futures
import os
import pathlib
import random
import re
import subprocess
import sys
import tempfile

ORDERS = ["open_session, session: 2", "close_session", "network_close_session", "deregister", "switch_off",
          "network_deregister", "register", "ping"]
JOIN = "at: 1s, who: g, do: register"


def network(rng):
    """The lines of a scenario up to its timeline, and the limits that give its links delays."""
    moves = rng.random() < 0.6
    links = [name for name in ["n2", "n3", "n4", "sbi", "xn"] if (moves or name != "xn") and rng.random() < 0.6]
    delay = lambda: rng.choice(["1ms", "4ms", "8ms"])
    limits = [f"cell: {{delay: {delay()}}}"] if not links or rng.random() < 0.5 else []
    if links:
        limits.append("links: {" + ", ".join(f"{name}: {{delay: {delay()}}}" for name in links) + "}")
    lines = ["format: 2", f"seed: {rng.randint(0, 999)}", 'network: {plmn: 999-70, slices: ["1"]}', "phones: {}",
             "capture: {interfaces: []}", "stop: {at: 60s}"]
    if moves:
        lines.append("radio: {environment: urban_macro}")
    lines.append("gnbs:")
    sleep = rng.choice(["", ", inactivity_timer: 1s", ", inactivity_timer: 3s"])
    for i, name in enumerate(["west", "east"]):
        place = f", position: {{x: {i * 500}, y: 0}}" if moves else ""
        lines.append(f'  {name}: {{id: 00000{i + 1}/24, tracking_area: "00000{rng.randint(1, 2)}"{sleep}{place}}}')
    group = "count: 1, first_supi: imsi-999700000000001, gnbs: [west, east], open_session_after: 1s"
    if rng.random() < 0.6:
        group += (f", traffic: {{data: {{every: {rng.choice(['3s', '5s'])}, "
                  f"{rng.choice(['uplink', 'downlink'])}: {{size: 300B}}}}}}")
    if moves:
        group += ", points: [{x: 0, y: 30}, {x: 500, y: 30}], mobility: {model: path, speed: 50km/h}"
    return lines + ["groups:", f"  g: {{{group}}}"], "limits: {" + ", ".join(limits) + "}"


def write(lines, limits, steps):
    timeline = [f"  s{i}: {{{step}}}" for i, step in enumerate(steps)]
    return "\n".join(lines + ([limits] if limits else []) + ["timeline:"] + timeline) + "\n"


def run(program, scenario):
    """How the run ended, why, and all that it printed."""
    with tempfile.TemporaryDirectory() as directory:
        file = pathlib.Path(directory, "random.yaml")
        file.write_text(scenario)
        try:
            done = subprocess.run([program, "sim", file], capture_output=True, text=True, timeout=60)
        except subprocess.TimeoutExpired:
            return "no end after 60 s", "", ""
    said = (done.stderr + done.stdout).replace(str(file), "random.yaml")
    why = re.search(r".*(?:panicked at|did not end as it should).*", said) or re.search(r".*", said)
    return done.returncode, why[0], done.stdout


def moments(printed):
    """When the phone or a gNB did something, in milliseconds, after the phone had its data session."""
    times = re.findall(r"^([\d.]+) +(?:g-1|west|east) +(?!measures)", printed, re.MULTILINE)
    return sorted({float(time) * 1000 for time in times if 2.5 < float(time) < 35})


# Steps that the program refused, with what it said, and those that it accepted in some scenario.
refused, accepted = {}, set()


def look(options, number):
    """Nothing, or what is wrong with the scenario of this number."""
    rng = random.Random(number)
    lines, limits = network(rng)
    steps = [JOIN]
    ended, why, printed = run(options.program, write(lines, limits, steps))
    for _ in range(rng.randint(1, 3)):
        if ended != 0 or not moments(printed):
            break
        at = round(rng.choice(moments(printed)) + rng.choice([-8, -2, 0, 1, 3, 8, 15, 25]))
        step = f"at: {at}ms, {rng.choice([f'who: g, do: {order}' for order in ORDERS] + options.step)}"
        result = run(options.program, write(lines, limits, steps + [step]))
        # The program refuses a step for which nothing is there, such as to close what is not open.
        if result[0] == 2:
            refused[step.split(", ", 1)[1]] = result[1]
            continue
        accepted.add(step.split(", ", 1)[1])
        steps.append(step)
        ended, why, printed = result
    if ended == 0:
        return None
    known = None
    if ended == 3 and options.before:
        known = "also before" if run(options.before, write(lines, limits, steps))[0] == 3 else None
    elif ended == 3:
        known = "also without delays" if run(options.program, write(lines, None, steps))[0] == 3 else None
    # The name of the last order and the reason, without numbers, tell one kind of failure from another.
    last = steps[-1].split("do: ")[1].split(",")[0]
    kind = f"exit {ended} after {last}: {re.sub(r'[0-9]+', '#', why)}"
    return known, kind, number, why, write(lines, limits, steps)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("program", type=os.path.abspath)
    parser.add_argument("--first", type=int, default=0, help="number of the first scenario")
    parser.add_argument("--count", type=int, default=500, help="how many scenarios")
    parser.add_argument("--step", action="append", default=[], help="a step without its time")
    parser.add_argument("--before", type=os.path.abspath, help="an older program to compare with")
    options = parser.parse_args()
    numbers = range(options.first, options.first + options.count)
    with concurrent.futures.ThreadPoolExecutor(len(os.sched_getaffinity(0))) as pool:
        found = [result for result in pool.map(lambda number: look(options, number), numbers) if result]
    for known, count in collections.Counter(result[0] for result in found if result[0]).items():
        print(f"{count} of {options.count} fail {known}, which is not reported")
    new = [result for result in found if not result[0]]
    kinds = collections.defaultdict(list)
    for _, kind, number, why, scenario in new:
        kinds[kind].append((len(scenario), number, why, scenario))
    for same in kinds.values():
        _, number, why, scenario = min(same)
        print(f"\n{len(same)} like number {number}: {why}\n\n{scenario}")
    print(f"{len(new)} of {options.count} are wrong")
    never = [step for step in options.step if step not in accepted]
    for step in never:
        print(f"never tried: {step}: {refused.get(step, 'no scenario chose it, so raise --count')}")
    return 1 if new or never else 0


if __name__ == "__main__":
    sys.exit(main())
