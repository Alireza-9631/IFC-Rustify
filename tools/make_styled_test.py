"""Adds presentation layers and shared surface styles to the small test models.

Writes tests/data/styled_<schema>.ifc. Run with IfcOpenShell installed (dev only)."""
import sys
import ifcopenshell
import ifcopenshell.guid

base = sys.argv[1] if len(sys.argv) > 1 else "crates/ifc-core/tests/data"
for name, schema in [("small_ifc4.ifc", "ifc4"), ("small_ifc2x3.ifc", "ifc2x3")]:
    f = ifcopenshell.open(f"{base}/{name}")
    colour = f.createIfcColourRgb(None, 0.8, 0.5, 0.2)
    rendering = f.createIfcSurfaceStyleRendering(colour)
    style = f.createIfcSurfaceStyle("Shared", "BOTH", [rendering])
    if f.schema == "IFC2X3":
        assignment = f.createIfcPresentationStyleAssignment([style])
        styles = [assignment]
    else:
        styles = [style]
    reps = [r for r in f.by_type("IfcShapeRepresentation") if r.RepresentationIdentifier == "Body"]
    for r in reps:
        for item in r.Items:
            f.createIfcStyledItem(item, styles, None)
    f.createIfcPresentationLayerAssignment("Layer A", None, reps[: len(reps) // 2], None)
    f.createIfcPresentationLayerAssignment("Layer B", None, reps[len(reps) // 2 :], None)
    f.write(f"{base}/styled_{schema}.ifc")
    print(name, len(reps), "body representations styled")
