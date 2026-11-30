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
