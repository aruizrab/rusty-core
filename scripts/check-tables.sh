#!/usr/bin/env bash
# Record a ping through the core with both event tables and have DuckDB read them. Needs Python with
# the package duckdb. PYTHON names another one than python3. The directory of a recorded run
# that has both tables can be named instead.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

run=${1:-$work/run}
if [[ -z ${1:-} ]]; then
  sed 's/^capture:$/&\n  tables: [parquet, jsonl]/' scenarios/one-ping.yaml >"$work/both.yaml"
  cargo run --quiet --locked -- sim "$work/both.yaml" "$run" >/dev/null
fi

"${PYTHON:-python3}" - "$run" <<'END'
import sys

import duckdb

directory = sys.argv[1]
# What docs/datasets.md says about the columns.
columns = {
    "id": "UBIGINT", "cause": "UBIGINT", "label": "UBIGINT",
    "time_ns": "UBIGINT", "node": "VARCHAR",
    "kind": "VARCHAR", "peer": "VARCHAR", "timer": "UBIGINT", "expires_ns": "UBIGINT",
    "interface": "VARCHAR", "name": "VARCHAR", "octets": "BLOB", "data": "JSON",
}
db = duckdb.connect()
db.sql(f"CREATE TABLE parquet AS FROM read_parquet('{directory}/events.parquet')")
found = {name: str(kind) for name, kind, *_ in db.sql("DESCRIBE parquet").fetchall()}
if found != columns:
    sys.exit(f"error: the columns of the Parquet file are {found}")

# JSON has no octets, so they are text there.
as_text = {**columns, "octets": "VARCHAR"}
db.sql(f"""CREATE TABLE jsonl AS SELECT * REPLACE (unhex(octets) AS octets)
    FROM read_json('{directory}/events.jsonl', format = 'newline_delimited', columns = {as_text})""")


def differing(other):
    comparable = "SELECT * REPLACE (data::VARCHAR AS data) FROM"
    return db.sql(f"""({comparable} parquet EXCEPT ALL {comparable} {other})
        UNION ALL ({comparable} {other} EXCEPT ALL {comparable} parquet)""").fetchall()


if rows := differing("jsonl"):
    sys.exit(f"error: the two files differ, first in {rows[0]}")

# Make sure that this finds faults.
db.sql("""CREATE TABLE damaged AS SELECT * REPLACE
    (id + (id = (SELECT max(id) FROM jsonl))::UBIGINT AS id) FROM jsonl""")
if len(differing("damaged")) != 2:
    sys.exit("error: a changed row was not noticed")

lost = db.sql("""SELECT id FROM parquet AS later WHERE cause IS NOT NULL AND NOT EXISTS
    (FROM parquet AS earlier WHERE earlier.id = later.cause AND earlier.id < later.id)""").fetchall()
if lost:
    sys.exit(f"error: the causes of these events are not in the table: {lost}")

[(rows,)] = db.sql("SELECT count(*) FROM parquet").fetchall()
phones = {name: "VARCHAR" for name in ("phone", "supi", "group", "profile", "preset")} | {"values": "JSON"}
db.sql(f"CREATE TABLE phones AS FROM read_parquet('{directory}/phones.parquet')")
found = {name: str(kind) for name, kind, *_ in db.sql("DESCRIBE phones").fetchall()}
if found != phones:
    sys.exit(f"error: the columns of the table of phones are {found}")
db.sql(f"""CREATE TABLE same_phones AS FROM
    read_json('{directory}/phones.jsonl', format = 'newline_delimited', columns = {phones})""")
[(differing_phones,)] = db.sql("""SELECT count(*) FROM (
    (FROM phones EXCEPT ALL FROM same_phones) UNION ALL (FROM same_phones EXCEPT ALL FROM phones))""").fetchall()
[(unknown,)] = db.sql("""SELECT count(*) FROM phones
    WHERE phone NOT IN (SELECT node FROM parquet)""").fetchall()
if differing_phones or unknown:
    sys.exit(f"error: {differing_phones} phones differ, and {unknown} are not in the events")

print(f"DuckDB reads the same {rows} events in both tables")
END
