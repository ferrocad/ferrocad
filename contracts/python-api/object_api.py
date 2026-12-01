# The shared surface both engines must answer identically.
#
# `FreeCAD.ActiveDocument` is set up by each harness (a CPython `newDocument`, a
# registry document on RustPython); everything after it is the surface under test.
doc = FreeCAD.ActiveDocument
obj = doc.addObject("App::FeatureTest", "Widget")
obj.addProperty("App::PropertyEnumeration", "Mode", "Base", "Mode")
obj.Mode = ["A", "B"]
obj.Mode = "B"
obj.addProperty("App::PropertyFloatList", "Points", "Base", "Points")
obj.Points = [1.0, 2.0, 3.0]
obj.Float = 3.5

fresh = doc.getObject("Widget")
print(fresh.Mode, len(fresh.Points), fresh.Points[1], fresh.Float)
print(len(doc.Objects))

# The primitive the shared classes use: the document JSON protocol, on both engines.
import json
import ferrocad as _fc
reply = json.loads(_fc.call('{"call": "get", "object": "Widget", "property": "Float"}'))
print(reply["ok"], reply["result"]["value"])

# `call` (text) and `dispatch` (values) are one protocol: the same request, the same
# answer, so a build can use the cheaper route without drifting.
print(json.loads(_fc.call('{"call": "names"}')) == _fc.dispatch({"call": "names"}))

# The shared class, written once over ferrocad.call, answers the same API.
from FreeCAD._shared import Document as SharedDocument

shared = SharedDocument()
sobj = shared.addObject("App::FeatureTest", "Shared")
sobj.addProperty("App::PropertyEnumeration", "Mode", "Base", "Mode")
sobj.Mode = ["A", "B"]
sobj.Mode = "B"
sobj.addProperty("App::PropertyFloatList", "Points", "Base", "Points")
sobj.Points = [4.0, 5.0, 6.0]
sobj.Float = 7.5
fresh_shared = shared.getObject("Shared")
print(fresh_shared.Mode, len(fresh_shared.Points), fresh_shared.Points[1], fresh_shared.Float)# A linked object is a tagged value: the wrapper comes back bound to the document the
# property was read from, not to whatever is active.
friend = shared.addObject("App::FeatureTest", "Friend")
sobj.addProperty("App::PropertyLink", "Ally", "Base", "Link")
sobj.Ally = friend
print(sobj.Ally.Name, sobj.Ally.Document.Name, type(sobj.Ally) is type(sobj))

# The document lists names; each object's row is read on its own.
print(len(shared.Objects), shared.getObject("Nope") is None, shared.Objects[0].Name)

# A property the object does not have is an AttributeError, so `hasattr` behaves.
print(hasattr(sobj, "Nope"), hasattr(sobj, "Points"))

# The object's row: the label is a document field (not a property), and the
# state/status rules come from the one implementation both engines call.
sobj.Label = "Renamed"
shared.recompute()
print(sobj.Label, sobj.TypeId, sobj.getStatusString(), sobj.State)

target = doc.addObject("App::FeatureTest", "Target")
holder = doc.addObject("App::FeatureTest", "Holder")
holder.addProperty("App::PropertyLink", "Base", "Base", "Link")
holder.Base = target
print([o.Name for o in target.InList], [o.Name for o in holder.OutList])
target.touch()
print("Touched" in target.State)
target.purgeTouched()
print("Touched" in target.State)

# A grouped transaction is one undo step; undo and redo walk the same stack.
obj.Float = 11.0
before = doc.UndoCount
doc.openTransaction("Pair")
obj.Float = 12.0
obj.Float = 13.0
doc.commitTransaction()
print(doc.UndoCount - before)
doc.undo()
print(obj.Float)
doc.redo()
print(obj.Float)

# A named document that is not open is a refusal, with the name in the reason.
missing = json.loads(_fc.call('{"call": "document", "document": "NoSuchDoc"}'))
print(missing["ok"], "NoSuchDoc" in missing["error"])
