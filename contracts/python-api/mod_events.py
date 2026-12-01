"""The mod-events contract: a mod subscribes by name and the host dispatches.

Run on both interpreters. The host's emission is the shell's (tested in Rust); this
checks the half a mod actually touches: the fixed vocabulary, the filter, the
"observe and keep going" rule for a raising handler, and the refusal of an invented id.
"""

import FerroCAD

print("events", ",".join(FerroCAD.events()))

seen = []


def handler(event):
    seen.append(event["id"])


FerroCAD.subscribe(["selection.changed", "transform.committed"], handler)
FerroCAD._dispatch_event(
    {
        "id": "selection.changed",
        "payload": {"selection": [{"object": "Box", "elements": []}], "active": "Box"},
    }
)
FerroCAD._dispatch_event(
    {"id": "document.edited", "payload": {"transaction": "Set", "objects": ["Box"]}}
)
print("seen", ",".join(seen))

calls = []


def raising(event):
    calls.append(event["id"])
    raise RuntimeError("boom")


FerroCAD.subscribe("transform.committed", raising)
for _ in range(2):
    FerroCAD._dispatch_event(
        {
            "id": "transform.committed",
            "payload": {"objects": ["Box"], "values": [1.0, 0.0, 0.0], "ok": True},
        }
    )
print("raising", len(calls))
# A raising handler is reported once and stays subscribed; the report is recorded on
# the facade so a host can log it (and so this contract does not depend on stderr).
print("errors", len(FerroCAD._event_errors))

try:
    FerroCAD.subscribe("nope", handler)
except ValueError as error:
    print("refused", error)
