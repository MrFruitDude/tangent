#!/usr/bin/env python3
"""Check the Linear importer's queries and test fixtures against Linear's public schema.

    curl -fsSL https://raw.githubusercontent.com/linear/linear/master/packages/sdk/src/schema.graphql -o .dev/linear.graphql
    (cd server && cargo test --lib imports::linear::pages::tests::import_queries -- --nocapture) > .dev/queries.log
    uv run --no-project --with 'graphql-core>=3.2.6,<3.3' python -I tools/check-linear-import.py .dev/linear.graphql .dev/queries.log
"""
from pathlib import Path
import json
import sys

from graphql import build_schema, execute_sync, parse, validate

schema = build_schema(Path(sys.argv[1]).read_text())
log = Path(sys.argv[2]).read_text()
queries = [json.loads(line.split("IMPORT_QUERY ", 1)[1]) for line in log.splitlines() if "IMPORT_QUERY " in line]
assert queries, "no queries in the log"
problems = [(q.split("(")[0], e.message) for q in queries for e in validate(schema, parse(q))]
operations = {parse(q).definitions[0].name.value: parse(q) for q in queries}

# The fixtures must be answers Linear could give: every field the importer asks for resolves.
pages = 0
root = Path(__file__).resolve().parent.parent / "server/tests/fixtures/import"
for name in ("linear", "linear-whole"):
    for route in json.loads((root / name / "routes.json").read_text()):
        if route["method"] != "POST":
            continue
        operation = operations[route["match"].rstrip("(")]
        page = json.loads((root / name / route["file"]).read_text())["data"]
        result = execute_sync(schema, operation, root_value=page, variable_values={"id": "sample"})
        problems += [(f"{name}/{route['file']}", e.message) for e in result.errors or []]
        pages += 1

for where, message in problems:
    print(f"{where}: {message}")
if problems:
    sys.exit(1)
print(f"{len(queries)} queries and {pages} fixture pages agree with the schema")
