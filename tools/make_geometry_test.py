"""Create an IFC4 model with one element per supported geometry type (dev-only).

    python tools/make_geometry_test.py out.ifc
"""
import sys, math
import ifcopenshell, ifcopenshell.guid

f = ifcopenshell.file(schema=sys.argv[2] if len(sys.argv) > 2 else "IFC4")
IFC2X3 = f.schema == "IFC2X3"
g = ifcopenshell.guid.new
P = lambda *c: f.createIfcCartesianPoint([float(x) for x in c])
D = lambda *c: f.createIfcDirection([float(x) for x in c])
def A3(loc=(0, 0, 0), z=None, x=None):
    return f.createIfcAxis2Placement3D(P(*loc), D(*z) if z else None, D(*x) if x else None)
def A2(loc=(0, 0), x=None):
    return f.createIfcAxis2Placement2D(P(*loc), D(*x) if x else None)

person = f.createIfcPerson(None, "Test", None)
org = f.createIfcOrganization(None, "Test", None)
po = f.createIfcPersonAndOrganization(person, org)
app = f.createIfcApplication(org, "1", "test", "test")
oh = f.createIfcOwnerHistory(po, app, None, "ADDED", None, None, None, 0)
mm = f.createIfcSIUnit(None, "LENGTHUNIT", "MILLI", "METRE")
rad = f.createIfcSIUnit(None, "PLANEANGLEUNIT", None, "RADIAN")
deg = f.createIfcConversionBasedUnit(f.createIfcDimensionalExponents(0, 0, 0, 0, 0, 0, 0), "PLANEANGLEUNIT", "DEGREE",
                                     f.createIfcMeasureWithUnit(f.createIfcPlaneAngleMeasure(math.pi / 180), rad))
units = f.createIfcUnitAssignment([mm, deg])
ctx = f.createIfcGeometricRepresentationContext(None, "Model", 3, 1e-5, A3(), None)
body = f.createIfcGeometricRepresentationSubContext("Body", "Model", None, None, None, None, ctx, None, "MODEL_VIEW", None)
project = f.createIfcProject(g(), oh, "Geometry test", None, None, None, None, [ctx], units)
site_pl = f.createIfcLocalPlacement(None, A3((1000, 2000, 0)))
site = f.createIfcSite(g(), oh, "Site", None, None, site_pl, None, None, "ELEMENT", None, None, None, None, None)
storey_pl = f.createIfcLocalPlacement(site_pl, A3((0, 0, 3000), (0, 0, 1), (0.8, 0.6, 0)))  # rotated storey
storey = f.createIfcBuildingStorey(g(), oh, "Level 1", None, None, storey_pl, None, None, "ELEMENT", 3000.0)
f.createIfcRelAggregates(g(), oh, None, None, project, [site])
f.createIfcRelAggregates(g(), oh, None, None, site, [storey])
elements = []

def add(cls, name, loc, items, rep_type="SweptSolid", z=None, x=None):
    pl = f.createIfcLocalPlacement(storey_pl, A3(loc, z, x))
    rep = f.createIfcShapeRepresentation(body, "Body", rep_type, items)
    pds = f.createIfcProductDefinitionShape(None, None, [rep])
    e = f.create_entity(cls, GlobalId=g(), OwnerHistory=oh, Name=name, ObjectPlacement=pl, Representation=pds)
    elements.append(e)
    return e

def ext(profile, depth, pos=None, d=(0, 0, 1)):
    return f.createIfcExtrudedAreaSolid(profile, pos or A3(), D(*d), float(depth))

# Parametric profiles.
add("IfcBeam", "I beam", (0, 0, 0), [ext(f.createIfcIShapeProfileDef("AREA", None, A2(), 200.0, 400.0, 10.0, 16.0, None), 5000, A3((0, 0, 0), (1, 0, 0), (0, 1, 0)), (0, 0, 1))])
add("IfcColumn", "Round column", (2000, 0, 0), [ext(f.createIfcCircleProfileDef("AREA", None, A2(), 150.0), 3000)])
add("IfcColumn", "Hollow rect column", (3000, 0, 0), [ext(f.createIfcRectangleHollowProfileDef("AREA", None, A2((50, 0)), 300.0, 200.0, 20.0, None, None), 3000)])
add("IfcColumn", "Tube", (4000, 0, 0), [ext(f.createIfcCircleHollowProfileDef("AREA", None, A2(), 100.0, 10.0), 2500, None, (0.3, 0, 1))])
add("IfcMember", "L angle", (5000, 0, 0), [ext(f.createIfcLShapeProfileDef("AREA", None, A2(), 100.0, 80.0, 8.0, None, None, None), 2000)])
add("IfcMember", "U channel", (6000, 0, 0), [ext(f.createIfcUShapeProfileDef("AREA", None, A2(), 200.0, 80.0, 6.0, 10.0, None, None, None), 2000)])
add("IfcMember", "T section", (7000, 0, 0), [ext(f.createIfcTShapeProfileDef("AREA", None, A2(), 150.0, 120.0, 8.0, 12.0, None, None, None, None, None), 2000)])
add("IfcMember", "C section", (8000, 0, 0), [ext(f.createIfcCShapeProfileDef("AREA", None, A2(), 200.0, 75.0, 3.0, 20.0, None), 2000)])
# Arbitrary profile with a hole, polyline outer, indexed curve with arc inner.
outer = f.createIfcPolyline([P(0, 0), P(4000, 0), P(4000, 3000), P(2000, 4000), P(0, 3000), P(0, 0)])
if IFC2X3:
    inner = f.createIfcPolyline([P(1000, 1000), P(2000, 1000), P(2000, 2000), P(1000, 2000), P(1000, 1000)])
else:
    pts = f.createIfcCartesianPointList2D([[1000.0, 1000.0], [2000.0, 1000.0], [2500.0, 1500.0], [2000.0, 2000.0], [1000.0, 2000.0]])
    inner = f.createIfcIndexedPolyCurve(pts, [f.createIfcLineIndex([1, 2]), f.createIfcArcIndex([2, 3, 4]), f.createIfcLineIndex([4, 5, 1])], False)
add("IfcSlab", "Slab with hole", (0, 5000, 0), [ext(f.createIfcArbitraryProfileDefWithVoids("AREA", None, outer, [inner]), 250)])
# Composite curve with a trimmed circle (degrees).
circ = f.createIfcCircle(A2((500, 0)), 500.0)
arc = f.createIfcTrimmedCurve(circ, [f.createIfcParameterValue(0.0)], [f.createIfcParameterValue(180.0)], True, "PARAMETER")
line = f.createIfcPolyline([P(0, 0), P(1000, 0)])
cc = f.createIfcCompositeCurve([f.createIfcCompositeCurveSegment("CONTINUOUS", True, arc), f.createIfcCompositeCurveSegment("CONTINUOUS", True, line)], False)
add("IfcSlab", "Half disc", (5000, 5000, 0), [ext(f.createIfcArbitraryClosedProfileDef("AREA", None, cc), 200)])
# Revolved solid (90 degrees).
add("IfcBuildingElementProxy", "Revolved", (9000, 0, 0), [f.createIfcRevolvedAreaSolid(f.createIfcRectangleProfileDef("AREA", None, A2((600, 0)), 200.0, 300.0), A3(), f.createIfcAxis1Placement(P(0, 0, 0), D(0, 1, 0)), 90.0)])
# Swept disk along a polyline.
add("IfcPipeSegment" if not IFC2X3 else "IfcFlowSegment", "Pipe", (0, 9000, 0), [f.createIfcSweptDiskSolid(f.createIfcPolyline([P(0, 0, 0), P(2000, 0, 0), P(2000, 1500, 500)]), 50.0, None, None, None)], "AdvancedSweptSolid")
# Faceted B-rep (a tetrahedron).
v = [P(0, 0, 0), P(1000, 0, 0), P(0, 1000, 0), P(0, 0, 1000)]
faces = [f.createIfcFace([f.createIfcFaceOuterBound(f.createIfcPolyLoop([v[a], v[b], v[c]]), True)]) for a, b, c in [(0, 2, 1), (0, 1, 3), (1, 2, 3), (0, 3, 2)]]
add("IfcBuildingElementProxy", "Brep", (11000, 0, 0), [f.createIfcFacetedBrep(f.createIfcClosedShell(faces))], "Brep")
if not IFC2X3:
    # Triangulated and polygonal face sets.
    pl3 = f.createIfcCartesianPointList3D([[0.0, 0, 0], [800.0, 0, 0], [800.0, 600, 0], [0.0, 600, 0], [400.0, 300, 700]])
    add("IfcBuildingElementProxy", "Tri mesh", (12000, 0, 0), [f.createIfcTriangulatedFaceSet(pl3, None, True, [[1, 2, 5], [2, 3, 5], [3, 4, 5], [4, 1, 5], [1, 3, 2], [1, 4, 3]], None)], "Tessellation")
    pfs = f.createIfcPolygonalFaceSet(pl3, True, [f.createIfcIndexedPolygonalFace([1, 2, 3, 4]), f.createIfcIndexedPolygonalFace([1, 2, 5]), f.createIfcIndexedPolygonalFace([2, 3, 5]), f.createIfcIndexedPolygonalFace([3, 4, 5]), f.createIfcIndexedPolygonalFace([4, 1, 5])], None)
    add("IfcBuildingElementProxy", "Poly mesh", (13000, 0, 0), [pfs], "Tessellation")
# Mapped items with a non-trivial origin and target.
map_rep = f.createIfcShapeRepresentation(body, "Body", "SweptSolid", [ext(f.createIfcRectangleProfileDef("AREA", None, A2((300, 0)), 600.0, 400.0), 700)])
rmap = f.createIfcRepresentationMap(A3((100, 50, 0), (0, 0, 1), (0, 1, 0)), map_rep)
for i in range(3):
    tgt = f.createIfcCartesianTransformationOperator3D(D(0, 1, 0), None, P(0, 0, 100 * i), 1.0, None)
    add("IfcFurniture" if not IFC2X3 else "IfcFurnishingElement", f"Table {i}", (i * 1500, 12000, 0), [f.createIfcMappedItem(rmap, tgt)], "MappedRepresentation", (0, 0, 1), (0, 1, 0))
# Boolean clipping (first operand shown).
wall_solid = ext(f.createIfcRectangleProfileDef("AREA", None, A2((2000, 100)), 4000.0, 200.0), 3000)
hs = f.createIfcHalfSpaceSolid(f.createIfcPlane(A3((0, 0, 2500), (0, 0.3, 1))), False)
add("IfcWall", "Clipped wall", (0, 15000, 0), [f.createIfcBooleanClippingResult("DIFFERENCE", wall_solid, hs)], "Clipping")
f.createIfcRelContainedInSpatialStructure(g(), oh, None, None, elements, storey)
f.write(sys.argv[1])
print("wrote", sys.argv[1], len(elements), "elements")
