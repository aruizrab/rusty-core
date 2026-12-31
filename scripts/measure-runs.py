#!/usr/bin/env python3
"""Measure what the formula for runs per hour in docs/performance.md needs, and how far off it is.

    measure-runs.py PROGRAM [--only batch,sim,...] [--rounds 3] [--tests 12] [--first 0]

PROGRAM is a rusty-core, best the downloaded one, because one from `cargo build` has another speed.
For each way to run, it prints what each part of a run costs in microseconds, then what the formula
says for random scenarios that it was not fitted to, and what they took. That is a few minutes for
each way. Needs Linux, Python and an idle machine, because it keeps all processors busy, as many
runs do. After changing `counts`, use another --first, or the tests are what it was fitted to.
"""

import argparse
import collections
import concurrent.futures
import math
import os
import pathlib
import random
import re
import shutil
import statistics
import subprocess
import tempfile
import time

# Those that this program may use, for example with taskset.
PROCESSORS = len(os.sched_getaffinity(0))
# Which command, whether it records, and which interfaces it captures.
WAYS = {
    "batch": ("batch", False, ""),
    "batch-events": ("batch", True, ""),
    "batch-packets": ("batch", True, "n2, n3, n4"),
    "sim": ("sim", False, ""),
    "sim-events": ("sim", True, ""),
    "sim-packets": ("sim", True, "n2, n3, n4"),
}
PARTS = ["run", "phone", "packet", "burst", "wake", "measurement", "level", "handover"]


def scenario(phones=1, gnbs=1, seconds=60, every=0.0, up=2, down=8, octets=1200, real=True,
             sleep=False, speed=0, measure_ms=200, spacing=500, over=1):
    """Phones that arrive within `over` seconds. With `every`, each sends a burst after so many
    seconds on average, and with `speed` in km/h it walks between gNBs."""
    side = math.ceil(math.sqrt(gnbs))
    lines = ["format: 2", "seed: 1", 'network: {plmn: 999-70, slices: ["1"]}', "phones: {}", "gnbs:"]
    for i in range(gnbs):
        place = f", position: {{x: {i % side * spacing}, y: {i // side * spacing}}}" if speed else ""
        quiet = ", inactivity_timer: 1s" if sleep else ""
        lines.append(f'  g{i}: {{id: {i + 1:06x}/24, tracking_area: "000001"{place}{quiet}}}')
    if speed:
        lines.append(f"radio: {{environment: urban_macro, measure_every: {measure_ms}ms}}")
    lines += ["groups:", "  all:", f"    count: {phones}", "    first_supi: imsi-999700000000001",
              f"    gnbs: [{', '.join(f'g{i}' for i in range(gnbs))}]", "    open_session_after: 500ms"]
    if speed:
        end = max(1, (side - 1) * spacing)
        lines += [f"    area: {{from: {{x: 0, y: 0}}, to: {{x: {end}, y: {end}}}}}",
                  f"    mobility: {{model: random_waypoint, speed: {speed}km/h}}"]
    if every:
        # When they sleep, all gaps are the same, so that each burst wakes a phone up.
        when = f"{round(every * 1000)}ms" if sleep else f"{{each_time: {{from: 0s, to: {round(every * 2000)}ms}}}}"
        lines += ["    traffic:", "      app:", f"        every: {when}",
                  f"        uplink: {{packets: {up}, octets: 200}}",
                  f"        downlink: {{packets: {down}, octets: {octets}}}",
                  f'    real_packets: "{100 if real else 0}%"']
    lines += [f"timeline: {{arrive: {{at: 1s, who: all, do: register, over: {over}s}}}}",
              "capture: {interfaces: [INTERFACES]}", f"stop: {{at: {seconds}s}}"]
    return "\n".join(lines) + "\n"


def bursts_of_a_phone(seconds, every, regular):
    """How many bursts one phone sends on average in this time. The first one comes after a gap, too."""
    if not every:
        return 0
    gaps = max(0, seconds) / every
    if regular:
        return int(gaps)
    # The gaps are random, from none to twice the average.
    return gaps - 1 / 3 if gaps > 2 else math.exp(gaps / 2) - 1


def counts(phones=1, gnbs=1, seconds=60, every=0.0, up=2, down=8, octets=1200, real=True,
           sleep=False, speed=0, measure_ms=200, spacing=500, over=1):
    """How often each part happens, worked out from the scenario as a user would."""
    there = phones * (seconds - 1 - over / 2)
    # Those that arrive later send less.
    waits = [over * (i + 0.5) / 100 for i in range(100)]
    bursts = phones * statistics.mean(bursts_of_a_phone(seconds - 2.5 - wait, every, sleep) for wait in waits)
    measurements = there * 1000 / measure_ms if speed else 0
    # The obstacles are only worked out in advance if enough phones use them (`radio_map` in
    # crates/portable/setup/src/simulation.rs): first where the line of sight ends, then the shadows.
    # Each has a value for each gNB and square of 50 m, in `urban_macro`.
    values = gnbs * ((math.ceil(math.sqrt(gnbs)) - 1) * spacing / 50) ** 2
    room = min(phones * 1000, 1 << 23)
    slower = 1 if 2 * values < room else 3 if values < room else 5
    # A phone goes to another gNB after so many meters, more if it measures seldom.
    meters = 60 + 5 * speed / 3.6 * measure_ms / 1000
    return {
        "run": 1,
        "phone": phones,
        # Without real packets, one message stands for all of a burst in each direction.
        "packet": bursts * (up + down if real else 2),
        "burst": bursts,
        # Each falls asleep once without having woken up.
        "wake": bursts + phones if sleep else 0,
        "measurement": measurements,
        "level": measurements * gnbs * slower,
        "handover": there * speed / 3.6 / meters if gnbs > 1 and not sleep else 0,
    }


def measure(program, way, text):
    """Seconds that a run takes one processor while all are busy, and MiB of memory of a run."""
    command, record, interfaces = WAYS[way]
    text = text.replace("INTERFACES", interfaces)
    with tempfile.TemporaryDirectory() as directory:
        work = pathlib.Path(directory)
        (work / "s.yaml").write_text(text)

        def start(arguments, name):
            with open(work / name, "wb") as output:
                process = subprocess.Popen([program, *arguments], stdout=output, stderr=output)
                _, status, usage = os.wait4(process.pid, 0)
            if status:
                raise SystemExit(f"{arguments} failed: {(work / name).read_text()[-2000:]}\n{text}")
            return usage.ru_maxrss / 1024

        began = time.monotonic()
        if command == "batch":
            runs = PROCESSORS * 2
            recording = ["--record", str(work / "runs")] if record else []
            memory = start(["batch", "--seeds", f"1-{runs}", "--jobs", str(PROCESSORS), *recording, str(work / "s.yaml")], "log") / PROCESSORS
        else:
            runs = PROCESSORS
            with concurrent.futures.ThreadPoolExecutor(PROCESSORS) as pool:
                memory = max(pool.map(lambda i: start(
                    ["sim", str(work / "s.yaml")] + ([str(work / f"run{i}")] if record else []), f"log{i}"), range(runs)))
        return (time.monotonic() - began) * PROCESSORS / runs, memory


def handovers(program, text):
    """How many there are in a run."""
    with tempfile.TemporaryDirectory() as directory:
        path = pathlib.Path(directory) / "s.yaml"
        path.write_text(text.replace("INTERFACES", ""))
        # Line by line, because the system counts the memory of this program for those that it starts.
        with subprocess.Popen([program, "sim", path], stdout=subprocess.PIPE, text=True) as run:
            return sum("sends UeContextRelease " in line for line in run.stdout)


# Each is mostly of one part, so going through them a few times finds the cost of all.
FITTED = [
    ("run", dict(phones=1)),
    ("phone", dict(phones=3000)),
    ("packet", dict(phones=1000, seconds=60, every=15, up=10, down=90)),
    ("burst", dict(phones=1000, seconds=60, every=1, real=False)),
    ("wake", dict(phones=1000, seconds=60, every=4, up=1, down=1, sleep=True)),
    ("measurement", dict(phones=1000, gnbs=1, speed=1)),
    ("level", dict(phones=1000, gnbs=36, speed=1, spacing=300)),
    ("handover", dict(phones=500, gnbs=9, speed=100)),
]


def fit(program, way, rounds, found):
    times = collections.defaultdict(list)
    for _ in range(rounds):
        for part, what in FITTED:
            times[part].append(measure(program, way, scenario(**what))[0])
    costs = dict.fromkeys(PARTS, 0.0)
    for _ in range(20):
        for part, what in FITTED:
            there = counts(**what) | {"handover": found[part]}
            costs[part] = max(0.0, (min(times[part]) - total(costs, there | {part: 0})) / there[part])
    spread = max(max(values) / min(values) - 1 for values in times.values())
    return costs, spread


def total(costs, there):
    return sum(costs[part] * there[part] for part in PARTS)


def draw(number):
    """A scenario of any kind, not one of those above."""
    of = random.Random(number)
    what = dict(phones=round(10 ** of.uniform(2, 3.7)), gnbs=of.randint(2, 40),
                seconds=of.choice([60, 120, 300, 600]), over=of.choice([1, 20, 50]))
    kind = number % 4
    if kind != 0:  # Traffic
        what |= dict(up=of.randint(1, 10), down=of.randint(1, 40), octets=of.choice([100, 600, 1300]),
                     real=of.random() < 0.7, sleep=of.random() < 0.3)
        # Few enough that a run takes seconds and not minutes.
        most = 400_000 if what["real"] else 100_000 * (what["up"] + what["down"])
        rate = most * 10 ** of.uniform(-1, 0) / (what["phones"] * what["seconds"] * (what["up"] + what["down"]))
        what["every"] = max(0.02, round(1 / rate, 3), 4 if what["sleep"] else 0)
    if kind != 1:  # Movement
        what |= dict(speed=of.choice([3, 5, 30, 100]), measure_ms=of.choice([200, 500, 1000]),
                     spacing=of.choice([200, 500, 800]))
        what["phones"] = min(what["phones"], 200_000 // what["seconds"])
    return what


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("program")
    options.add_argument("--rounds", type=int, default=3)
    options.add_argument("--only", default=",".join(WAYS), help="which ways to run, of " + ", ".join(WAYS))
    options.add_argument("--tests", type=int, default=12, help="how many random scenarios")
    options.add_argument("--first", type=int, default=0, help="number of the first of them")
    options = options.parse_args()
    program = shutil.which(options.program) or options.program
    version = subprocess.run([program, "--version"], capture_output=True, text=True, check=True).stdout.strip()
    model = re.search("model name\\s*: (.*)", pathlib.Path("/proc/cpuinfo").read_text())
    print(f"{version} on {PROCESSORS} processors, {model[1] if model else 'unknown model'}")
    found = {part: handovers(program, scenario(**what)) for part, what in FITTED}
    print("microseconds   " + "".join(f"{part:>12}" for part in PARTS))
    for way in options.only.split(","):
        costs, spread = fit(program, way, options.rounds, found)
        print(f"{way:15}" + "".join(f"{costs[part] * 1e6:12.2f}" for part in PARTS)
              + f"   equal runs differ by up to {spread:.0%}", flush=True)
        few, many = (measure(program, way, scenario(phones=phones, every=0.05 * phones / 100))[1] for phones in (100, 10_000))
        print(f"  memory of a run: {few:.0f} MiB, and {(many - few) * 1024 / 9_900:.1f} KiB for each phone")
        errors = []
        for number in range(options.first, options.first + options.tests):
            what = draw(number)
            took, memory = measure(program, way, scenario(**what))
            said = total(costs, counts(**what))
            errors.append(said / took - 1)
            print(f"  said {said:7.2f} s, took {took:7.2f} s, {errors[-1]:+5.0%}, {memory:4.0f} MiB: {what}", flush=True)
        if errors:
            sizes = sorted(abs(error) for error in errors)
            print(f"  off by {statistics.median(sizes):.0%} in the middle, {sizes[-1]:.0%} at most")


if __name__ == "__main__":
    main()
