"""Validate actual retention requests and responses against both signed and shared contracts."""
import json
from jsonschema import Draft202012Validator

shared = json.load(open("/contracts/settings/v1.openapi.json"))
files = json.load(open("/files/files.openapi.json"))
records = json.load(open("/answers.json"))
assert set(records) == {"Snapshot", "Effective", "Write", "Conflict"}
assert {error["code"] for error in records["Conflict"]} == {"REQUEST_ID_REUSED", "STALE_REVISION"}
routes = files["paths"]
personal = routes["/api/v1/plugins/org.fuzzypeanut.files/settings/personal"]
effective = routes["/api/v1/plugins/org.fuzzypeanut.files/settings/effective"]
def schema(obj):
    return obj["content"]["application/json"]["schema"]

operations = {
    "Snapshot": [schema(personal[verb]["responses"]["200"]) for verb in ("get", "put")],
    "Effective": [schema(effective["get"]["responses"]["200"])],
    "Write": [schema(personal["put"]["requestBody"])],
    "Conflict": [schema(personal["put"]["responses"]["409"])],
}
for name, examples in records.items():
    assert examples, name
    validators = [Draft202012Validator({**shared, "$ref": "#/components/schemas/" + name})]
    validators.extend(Draft202012Validator({**files, **spec}) for spec in operations[name])
    for example in examples:
        for validator in validators:
            validator.validate(example)
print("PASS Files retention requests, snapshots, effective settings and both conflicts conform to settings v1 and the Files API")
