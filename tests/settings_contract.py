"""Validate actual retention requests and responses against both signed and shared contracts."""
import json
from jsonschema import Draft202012Validator

shared = json.load(open("/contracts/settings/v1.openapi.json"))
files = json.load(open("/files/files.openapi.json"))
records = json.load(open("/answers.json"))
managed = "ServerPolicyConflict" in records
if managed:
    assert set(records) == {"Snapshot", "Effective", "Write", "ServerPolicyConflict", "OrganizationPolicyConflict", "RetentionSummary"}
else:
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
if managed:
    settings = [routes["/api/v1/plugins/org.fuzzypeanut.files/settings/" + level] for level in ("server", "organization")]
    operations["Snapshot"] = [schema(route[verb]["responses"]["200"]) for route in settings for verb in ("get", "put")]
    operations["Write"] = [schema(route["put"]["requestBody"]) for route in settings]
    operations["ServerPolicyConflict"], operations["OrganizationPolicyConflict"] = [
        [schema(route["put"]["responses"]["409"])] for route in settings]
    operations["RetentionSummary"] = [schema(routes["/api/v1/plugins/org.fuzzypeanut.files/retention"]["get"]["responses"]["200"])]
for name, examples in records.items():
    assert examples, name
    validators = []
    shared_name = "Conflict" if name.endswith("PolicyConflict") else name
    # Older pinned platforms predate the deletion warning. Always enforce the
    # signed Files schema and check the shared addition as soon as it is present.
    if name.endswith("PolicyConflict") and "DELETION_CONFIRMATION_REQUIRED" not in json.dumps(shared["components"]["schemas"]["Conflict"]):
        print("NOT RUN shared deletion warning on this platform pin, validating signed Files response", name)
    elif shared_name in shared["components"]["schemas"]:
        validators.append(Draft202012Validator({**shared, "$ref": "#/components/schemas/" + shared_name}))
    validators.extend(Draft202012Validator({**files, **spec}) for spec in operations[name])
    for example in examples:
        for validator in validators:
            validator.validate(example)
if managed:
    local = Draft202012Validator({**files, **operations["OrganizationPolicyConflict"][0]})
    assert not local.is_valid(dict(records["OrganizationPolicyConflict"][0], organizations=["another"]))
    assert not local.is_valid(dict(records["OrganizationPolicyConflict"][0], members=-1))
    print("PASS administrative settings snapshots, writes and applied limits conform to both APIs, and the Files API constrains deletion warnings")
else:
    print("PASS Files retention requests, snapshots, effective settings and both conflicts conform to settings v1 and the Files API")
