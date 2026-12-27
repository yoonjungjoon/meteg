# /// script
# requires-python = ">=3.10"
# dependencies = ["PyYAML>=6,<7", "jsonschema>=4.10,<5"]
# ///
"""Compare the v1 API design with the checked-in ts-rs output.

Run with 'mise exec -- uv run scripts/check-contract.py'. The Rust binding
test separately ensures that index.ts was generated from the current DTOs.
"""
import json
import re
from pathlib import Path

import yaml
from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[1]
DOC = ROOT / "docs/design/2026-12-27-api-design-v0.0.1.md"
TYPES = ROOT / "apps/web/src/api/generated/index.ts"

# M3 operations, including the two distinct methods on /runs.
OPERATIONS = {
    "POST /auth/exchange": ("exchangeCode", "Exchange", "ClientSession"),
    "POST /auth/logout": ("logout", None, None),
    "GET /projects": ("listProjects", None, "ProjectPage"),
    "GET /projects/{project_id}": ("getProject", None, "ProjectDetail"),
    "GET /snapshot": ("getSnapshot", None, "Snapshot"),
    "GET /events": ("streamEvents", None, "SSE"),
    "GET /runs": ("listRuns", None, "RunPage"),
    "POST /runs": ("createRun", "CreateRun", "Receipt"),
    "GET /runs/{run_id}": ("getRun", None, "RunDetail"),
    "POST /runs/{run_id}/commands": ("submitCommand", "Command", "Receipt"),
    "GET /runs/{run_id}/calls": ("listCalls", None, "CallPage"),
    "GET /tasks/{task_id}/attempts": ("listAttempts", None, "AttemptPage"),
    "GET /attempts/{attempt_id}": ("getAttempt", None, "AttemptDetail"),
    "GET /attempts/{attempt_id}/log": ("getAttemptLog", None, "LogPage"),
    "GET /candidates/{candidate_id}": ("getCandidate", None, "Candidate"),
    "GET /candidates/{candidate_id}/diff": ("getDiff", None, "Diff"),
    "GET /artifacts/{artifact_id}": ("getArtifact", None, "Artifact"),
}
EVENTS = {"change": "Change", "capacity": "Capacity", "reset_required": "Reset"}


def check(condition, message):
    if not condition:
        raise SystemExit(f"API contract mismatch: {message}")


def ref(node):
    return node["$ref"].removeprefix("#/components/schemas/")


def payload(node):
    if not node or "content" not in node:
        return None
    if "text/event-stream" in node["content"]:
        events = {k: ref(v) for k, v in node["x-sse-events"].items()}
        check(events == EVENTS, f"SSE event names and payloads: {events}")
        return "SSE"
    return ref(node["content"]["application/json"]["schema"])


def operations(spec):
    routes = {f"{verb.upper()} {path}": op for path, methods in spec["paths"].items()
              for verb, op in methods.items()}
    check(routes.keys() == OPERATIONS.keys(), routes.keys() ^ OPERATIONS.keys())
    for path, op in routes.items():
        name, request, response = OPERATIONS[path]
        check(op["operationId"] == name, f"{path} should be {name}")
        check(payload(op.get("requestBody")) == request, f"{name} request")
        replies = [payload(node) for code, node in op["responses"].items() if code.startswith("2")]
        check(set(replies) == {response}, f"{name} response: {replies}")


def schema_shape(node):
    """Represent objects by field and optionality, unions as unordered sets."""
    if "$ref" in node:
        return ref(node)
    if "const" in node:
        return json.dumps(node["const"])
    if "enum" in node:
        return frozenset(map(json.dumps, node["enum"]))
    for union in ("oneOf", "anyOf"):
        if union in node:
            return frozenset(map(schema_shape, node[union]))
    kind = node["type"]
    if kind == "object":
        required = set(node.get("required", ()))
        fields = node["properties"]
        check(node.get("additionalProperties") is False and required <= fields.keys(),
              f"expected closed schema with declared fields: {fields.keys()}")
        return tuple(sorted((k, k not in required, schema_shape(v)) for k, v in fields.items()))
    if kind == "array":
        return ("array", schema_shape(node["items"]))
    return "number" if kind == "integer" else kind


def bindings(schemas, source):
    # ts-rs emits named declarations for nested objects and enums. Inline
    # those helpers only; a U63 reference must not silently change to string.
    decl = {}
    for line in source.splitlines():
        if not line.strip() or line.startswith("//"):
            continue
        m = re.fullmatch(r"export type (\w+) = (.+);", line)
        check(m and m[1] not in decl, f"unrecognized or duplicate declaration: {line}")
        decl[m[1]] = m[2]

    def ts_shape(expr):
        if expr.startswith("{") and expr.endswith("}"):
            fields = []
            for part in expr[1:-1].strip().rstrip(",").split(","):
                key, value = part.strip().split(": ", 1)
                fields.append((key.rstrip("?"), key.endswith("?"), ts_shape(value)))
            return tuple(sorted(fields))
        if expr.startswith("Array<") and expr.endswith(">"):
            return ("array", ts_shape(expr[6:-1]))
        if " | " in expr:
            return frozenset(map(ts_shape, expr.split(" | ")))
        if expr in decl and expr not in schemas:
            return ts_shape(decl[expr])
        return expr

    for name, node in schemas.items():
        check(name in decl, f"missing type {name}")
        expected = schema_shape(node)
        got = ts_shape(decl[name])
        check(got == expected, f"{name}\n  expected {expected}\n  actual   {got}")


def examples(spec, doc):
    schemas = spec["components"]["schemas"]
    validators = {name: Draft202012Validator({
        "$ref": f"#/components/schemas/{name}", "components": spec["components"],
    }) for name in schemas}
    values = {}
    cases = re.findall(r"^\*\*(\w+)\*\*[^\n]*\n```json\n(.*?)\n```", doc, re.S | re.M)
    check(len(cases) == doc.count("```json\n") and "Problem" in dict(cases),
          "every JSON example must have a schema heading")
    for name, raw in cases:
        values[name] = json.loads(raw)
        validators[name].validate(values[name])
    events = re.findall(r"^(?:id: (\d+)\n)?event: (\w+)\ndata: (.+)$", doc, re.M)
    check({name for _, name, _ in events} == EVENTS.keys(), "missing SSE example")
    for event_id, name, body in events:
        data = json.loads(body)
        validators[EVENTS[name]].validate(data)
        check(event_id == data.get("event_id", ""), f"SSE id: {name}")

    values["RejectCode"] = dict(values["ApproveCode"], type="reject", reason="revise")
    approve_report = dict(values["RejectReport"], type="approve")
    del approve_report["reason"]
    values["ApproveReport"] = approve_report
    commands = validators["Command"]
    variants = schemas["Command"]["oneOf"]
    check(len(variants) == 8, "expected all eight command variants")
    for variant in variants:
        name = ref(variant)
        example = values[name]
        validators[name].validate(example)
        commands.validate(example)
        check(not commands.is_valid(dict(example, unknown=True)), f"{name} accepts unknown fields")
        check(not commands.is_valid(dict(example, expected_revision=7)), f"{name} accepts numeric revision")
    return len(cases), len(events)


def main():
    doc = DOC.read_text(encoding="utf-8")
    block = re.search(r"^```yaml\n(.*?)\n```$", doc, re.M | re.S)
    check(block, f"missing OpenAPI YAML in {DOC}")
    spec = yaml.safe_load(block[1])
    check(spec["openapi"] == "3.1.0" and spec["servers"] == [{"url": "/api/v1"}], "API version")
    operations(spec)
    schemas = spec["components"]["schemas"]
    bindings(schemas, TYPES.read_text(encoding="utf-8"))
    cases, events = examples(spec, doc)
    print(f"API contract passed: {len(OPERATIONS)} operations, {len(schemas)} schemas, "
          f"8 commands, {cases} JSON and {events} SSE examples")


if __name__ == "__main__":
    main()
