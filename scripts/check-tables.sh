#!/usr/bin/env bash
# Record a ping through the core and have DuckDB read the event tables. Needs Python with
# the package duckdb. PYTHON names another one than python3.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cargo run --quiet --locked -- sim scenarios/one-ping.yaml "$work/run" >/dev/null

"${PYTHON:-python3}" - "$work/run" <<'END'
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
db.sql("CREATE TABLE damaged AS SELECT * REPLACE (id + (id = 13)::UBIGINT AS id) FROM jsonl")
if len(differing("damaged")) != 2:
    sys.exit("error: a changed row was not noticed")

# A measurement has no number, but its time.
lost = db.sql("""SELECT * FROM parquet AS later WHERE cause IS NOT NULL AND NOT EXISTS
    (FROM parquet AS earlier WHERE earlier.id = later.cause AND earlier.time_ns <= later.time_ns
        AND (earlier.id < later.id OR later.kind = 'measured'))""").fetchall()
if lost:
    sys.exit(f"error: the causes of these rows are not in the table: {lost}")

[(unnumbered,)] = db.sql("SELECT count(*) FROM parquet WHERE (id IS NULL) != (kind = 'measured')").fetchall()
if unnumbered:
    sys.exit(f"error: {unnumbered} rows have no number, or are measurements with one")

[(rows,)] = db.sql("SELECT count(*) FROM parquet").fetchall()
print(f"DuckDB reads the same {rows} rows in both tables")
END
