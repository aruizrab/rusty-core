#!/usr/bin/env bash
# Record scenarios/first-dataset.yaml, with 1,000 phones, faults and phones that misbehave, and
# check the whole dataset with tools of others. Needs tshark 4.2 or later, jq, Python with the
# package duckdb, and promtool. PYTHON and PROMTOOL name others than those in the path.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

scenario=scenarios/first-dataset.yaml
record() { # scenario, directory
  cargo run --quiet --locked -- sim "$1" "$2" >"$2.txt"
}
run=$work/run
# Without its faults, the command fails if anyone who behaves is not served. With them, it
# cannot tell.
faults='do: \(drop\|delay\|change\|duplicate\|disconnect\|restart\)\b'
sed "/^  .*$faults/d" "$scenario" >"$work/no-faults.yaml"
if cmp -s "$scenario" "$work/no-faults.yaml" || grep -q "$faults" "$work/no-faults.yaml"; then
  echo "error: the faults are still in the scenario" >&2
  exit 1
fi
# By default there is only the Parquet file, so another run has both, to compare them.
sed 's/^capture:$/&\n  tables: [parquet, jsonl]/' "$scenario" >"$work/both.yaml"
cargo build --quiet --locked # Once, before the runs, which go on at the same time.
record "$scenario" "$run" & first=$!
record "$scenario" "$work/again" & second=$!
record "$work/no-faults.yaml" "$work/no-faults" & third=$!
record "$work/both.yaml" "$work/both" & fourth=$!
wait "$first"
wait "$second"
wait "$third" || { tail -n 2 "$work/no-faults.txt" >&2; exit 1; }
wait "$fourth"
cmp "$run/manifest.json" "$work/again/manifest.json"
jq -e .valid "$run/validation.json" >/dev/null || { cat "$run/validation.json" >&2; exit 1; }
cmp "$run/events.parquet" "$work/both/events.parquet"

# The manifest has the right checksum of every other file, except host.json.
jq -r '.files | to_entries[] | "\(.value.sha256)  \(.key)"' "$run/manifest.json" >"$work/sums"
(cd "$run" && sha256sum --check --strict --quiet "$work/sums")
diff <(jq -r '.files | keys[]' "$run/manifest.json" | LC_ALL=C sort) \
  <(find "$run" -type f ! -name host.json ! -name manifest.json -printf '%f\n' | LC_ALL=C sort)

scripts/check-tables.sh "$work/both"
scripts/check-metrics.sh "$run"

"${PYTHON:-python3}" - "$run" "$work" <<'END'
import subprocess
import sys

import duckdb

run, work = sys.argv[1:]
db = duckdb.connect()
db.sql(f"CREATE TABLE events AS FROM read_parquet('{run}/events.parquet')")


def one(query):
    return db.sql(query).fetchall()[0][0]


def nothing(problem, query):
    if rows := db.sql(query).fetchall():
        sys.exit(f"error: {problem}: {len(rows)} times, first {rows[0]}")


def at_least(what, minimum, query):
    if (found := one(query)) < minimum:
        sys.exit(f"error: {what}: {found}, not at least {minimum}")
    return found


# The population. A few phones may fail because of the faults, but not many.
phones = one("""SELECT count(DISTINCT node) FROM events
    WHERE kind = 'sent' AND interface = 'n1' AND node NOT LIKE 'gnb-%'""")
if phones != 1000:
    sys.exit(f"error: {phones} phones, not 1000")
opened = at_least("phones that opened a data session", 950, """SELECT count(DISTINCT node)
    FROM events WHERE kind = 'reported' AND name = 'SessionOpened'""")
nothing("a phone registered, but never opened the data session that it wants", """
    SELECT DISTINCT node FROM events WHERE kind = 'reported' AND name = 'Registered'
        AND node SIMILAR TO '(people|cameras|meters)-[0-9]+'
        AND node NOT IN (SELECT node FROM events
            WHERE kind = 'reported' AND name = 'SessionOpened')""")
for direction in "In", "Out":
    at_least(f"user packets on N3, {direction}", 40_000, f"""SELECT
        sum((data->>'value')::UBIGINT)::BIGINT FROM events
        WHERE kind = 'measured' AND name = 'GTP.{direction}DataPktN3UPF'""")

# One phone does what the others do not: it pings, and it leaves without a session.
reports = [name for name, in db.sql("""SELECT name FROM events
    WHERE kind = 'reported' AND node = 'visitor' ORDER BY id""").fetchall()]
if reports != ["NetworkAuthenticated", "Secured", "Registered", "SessionOpened", "PingAnswered",
               "SessionClosed", "SessionOpened", "SessionClosed", "Deregistered"]:
    sys.exit(f"error: the phone visitor reports {reports}")

# Every fault and misbehavior of the scenario happened, and all but lost messages, which
# have no consequences, are the label of others.
effects = dict(db.sql("""SELECT coalesce(source.data->>'fault', source.data->>'$'), count(event.id)
    FROM events AS source LEFT JOIN events AS event ON event.label = source.id
    WHERE source.kind = 'fault' OR source.name = 'Misbehaves' GROUP BY 1""").fetchall())
expected = {"lossy-n2", "slow-n4", "broken-radio", "double-n3", "cut", "crash",
            "Replay", "Flood", "Malformed", "WrongKeys"}
if effects.keys() != expected:
    sys.exit(f"error: the sources of labels are {sorted(effects)}")
if without := [name for name in expected - {"lossy-n2"} if not effects[name]]:
    sys.exit(f"error: no event has the label of {without}")
nothing("a dropped message arrived", """FROM events AS arrived JOIN events AS dropped
    ON dropped.name = 'Dropped' AND dropped.kind = 'fault'
    AND arrived.cause IN (dropped.id, dropped.cause) WHERE arrived.kind = 'received'""")

# Every label is what docs/datasets.md says, from causes alone. What goes on by the clock has none, unless it is due at once.
# Traffic that a step with `fault: true` gives has the label of the step, but this scenario has none.
nothing("a label is wrong", """
    WITH misbehaves AS (SELECT id, cause FROM events WHERE name = 'Misbehaves'),
    before AS (SELECT event.id, max(misbehaves.id) AS source FROM events AS event
        JOIN misbehaves ON misbehaves.cause = event.cause AND misbehaves.id < event.id
        GROUP BY event.id)
    SELECT event.id, event.label FROM events AS event
    LEFT JOIN events AS cause ON cause.id = event.cause
    LEFT JOIN before ON before.id = event.id
    WHERE event.label IS DISTINCT FROM
        CASE WHEN event.kind = 'measured' THEN NULL
            WHEN event.kind = 'timer_set' AND event.expires_ns > event.time_ns AND (event.name IN ('Burst', 'Push', 'Count',
                'Inactivity', 'Rest', 'Heartbeat', 'Measurement', 'PeriodicUpdate', 'RestUpdate', 'Renew', 'Period', 'UsageTime')
                OR event.name = 'Silence' AND event.node = 'upf') THEN NULL
            WHEN cause.kind = 'fault' THEN cause.id ELSE coalesce(before.source, cause.label) END""")


def tshark(capture, *arguments):
    """Read fields of each packet. The first is its identifier, the number of the event."""
    checks = ("sctp.checksum:crc-32c", "ip.check_checksum:TRUE", "udp.check_checksum:TRUE",
              "nas-5gs.null_decipher:TRUE")
    command = ["tshark", "-r", capture, "-T", "fields", "-E", "separator=/t",
               *(part for check in checks for part in ("-o", check)),
               "-e", "frame.packet_id", *arguments]
    printed = subprocess.run(command, check=True, stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL, text=True).stdout
    return [line.split("\t") for line in printed.splitlines()]


def compare(interface, capture):
    """Count the messages that differ between a capture and the table."""
    # Wireshark only has the octets of a message as one field if nothing reads them further.
    unread = {"n1": "nas-5gs", "n2": "ngap"}.get(interface)
    payload = (["--disable-protocol", unread, "-e", "data.data"] if unread
               else ["-E", "occurrence=f", "-e", "udp.payload"])
    packets = tshark(capture, *payload)
    captured = {int(number): octets for number, octets in packets}
    # N2Lost has no octets, because it is no real message.
    sent = {number: octets.hex() for number, octets in db.sql(f"""SELECT id, octets FROM events
        WHERE kind = 'sent' AND interface = '{interface}' AND octets IS NOT NULL""").fetchall()}
    if not sent:
        sys.exit(f"error: no message was sent on {interface}")
    different = sum(captured.get(number) != sent.get(number) for number in captured | sent)
    return len(sent), different + len(packets) - len(captured) # Also if one is there twice.


COMMENT = 0x100000 # The severity of a comment in the capture, which is no complaint.
packets = 0
complaints = []
for interface in "n1", "n2", "n3", "n4":
    capture = f"{run}/{interface}.pcapng"
    count, different = compare(interface, capture)
    if different:
        sys.exit(f"error: {different} messages differ between {capture} and the table")
    packets += count
    for number, severities, text in tshark(capture, "-e", "_ws.expert.severity",
                                           "-e", "_ws.expert.message"):
        if any(int(severity) != COMMENT for severity in severities.split(",") if severity):
            complaints.append((int(number), interface, text))

# Make sure that this finds faults.
with open(f"{run}/n2.pcapng", "rb") as whole, open(f"{work}/damaged.pcapng", "wb") as damaged:
    damaged.write(whole.read().replace(b"gnb-1", b"gnb-9"))
if compare("n2", f"{work}/damaged.pcapng")[1] == 0:
    sys.exit("error: a changed message in the capture was not noticed")

# What Wireshark finds wrong was broken on purpose, so it has the label of that. On N1, the phone
# that misbehaves sent it itself. On N2 and N3, a gNB passes on what a phone sent or what broke on
# the radio, in a message that carries it. The core has the label too when it answers, but has to
# answer correctly. So do gNBs in all other messages.
db.sql("CREATE TABLE complaints (id UBIGINT, interface VARCHAR, message VARCHAR)")
db.executemany("INSERT INTO complaints VALUES (?, ?, ?)", complaints)
if missing := {"n1", "n2", "n3"} - {interface for _, interface, _ in complaints}:
    sys.exit(f"error: Wireshark finds nothing wrong on {sorted(missing)}, "
             "although messages there are broken")
nothing("Wireshark finds something wrong that nobody broke", """
    SELECT complaints.*, events.node, events.name, source.data FROM complaints
    LEFT JOIN events USING (id) LEFT JOIN events AS source ON source.id = events.label
    WHERE NOT coalesce(CASE complaints.interface
        WHEN 'n1' THEN source.data->>'$' IN ('Malformed', 'WrongKeys')
            AND events.node = source.node
        WHEN 'n2' THEN coalesce(source.data->>'fault', source.data->>'$')
                IN ('broken-radio', 'Malformed', 'WrongKeys')
            AND events.node LIKE 'gnb-%'
            AND events.name IN ('InitialUeMessage', 'UplinkNasTransport')
        WHEN 'n3' THEN source.data->>'fault' = 'broken-radio'
            AND events.node LIKE 'gnb-%' AND events.name = 'Data'
        END, false)""")

labelled = one("SELECT count(label) FROM events")
print(f"{phones} phones, of which {opened} opened a data session, and {labelled} events with labels")
print(f"Wireshark reads the same {packets} messages as in the table, "
      f"and all {len(complaints)} that it finds wrong were broken on purpose")
END
