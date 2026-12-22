"""Makes tests/data/cuts_ifc2x3.ifc (boolean cuts, half spaces, openings, radians) and its
reference tests/data/cuts_ifc2x3_ref.csv (guid, name, bounds, volume) computed with
IfcOpenShell.

    python tools/make_cut_test.py            # needs ifcopenshell and numpy

The file declares a DEGREE unit it doesn't use (like Tekla exports) while the project's
plane angle unit is the radian.
"""

import csv
import math
import multiprocessing
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
DATA = os.path.join(HERE, "..", "crates", "ifc-core", "tests", "data")
OUT = os.path.join(DATA, "cuts_ifc2x3.ifc")
REF = os.path.join(DATA, "cuts_ifc2x3_ref.csv")

lines = []
n = [100]


def e(text):
    n[0] += 1
    lines.append(f"#{n[0]}={text};")
    return f"#{n[0]}"


def pt(*c):
    return e("IFCCARTESIANPOINT((" + ",".join(f"{float(v)!r}" for v in c) + "))")


def d(*c):
    return e("IFCDIRECTION((" + ",".join(f"{float(v)!r}" for v in c) + "))")


def a3(loc=(0, 0, 0), z=None, x=None):
    zz = d(*z) if z else "$"
    xx = d(*x) if x else "$"
    return e(f"IFCAXIS2PLACEMENT3D({pt(*loc)},{zz},{xx})")


def a2(loc=(0, 0)):
    return e(f"IFCAXIS2PLACEMENT2D({pt(*loc)},$)")


def ext(profile, depth, pos=None, dirn=(0, 0, 1)):
    return e(f"IFCEXTRUDEDAREASOLID({profile},{pos or a3()},{d(*dirn)},{float(depth)!r})")


def rect(x, y, at=(0, 0)):
    return e(f"IFCRECTANGLEPROFILEDEF(.AREA.,$,{a2(at)},{float(x)!r},{float(y)!r})")


def circle(r, at=(0, 0)):
    return e(f"IFCCIRCLEPROFILEDEF(.AREA.,$,{a2(at)},{float(r)!r})")


guid_n = [0]


def guid():
    guid_n[0] += 1
    chars = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$"
    v, s = guid_n[0], ""
    for _ in range(22):
        s = chars[v % 64] + s
        v //= 64
    return "2" + s[1:]


products = []


def add(cls, name, loc, items, rep_type="CSG"):
    place = e(f"IFCLOCALPLACEMENT(#30,{a3(loc)})")
    rep = e(f"IFCSHAPEREPRESENTATION(#20,'Body','{rep_type}',({','.join(items)}))")
    pds = e(f"IFCPRODUCTDEFINITIONSHAPE($,$,({rep}))")
    g = guid()
    if cls == "IFCWALL":
        p = e(f"IFCWALL('{g}',#5,'{name}',$,$,{place},{pds},$)")
    else:
        p = e(f"{cls}('{g}',#5,'{name}',$,$,{place},{pds},$)")
    products.append(p)
    return p, place


# 1. Plate cut by a hollow pipe going through it (Tekla style: the cut is the pipe solid).
plate = ext(rect(1000, 1000), 10)
hollow = e(f"IFCCIRCLEHOLLOWPROFILEDEF(.AREA.,'PIPE864*10',{a2()},432.,10.)")
pipe = ext(hollow, 300, a3((0, 0, -100)))
cut = e(f"IFCBOOLEANRESULT(.DIFFERENCE.,{plate},{pipe})")
add("IFCPLATE", "Plate cut by pipe", (0, 0, 0), [cut])


def surface_style(r, g, b):
    rgb = e(f"IFCCOLOURRGB($,{r!r},{g!r},{b!r})")
    rendering = e(f"IFCSURFACESTYLERENDERING({rgb},0.,$,$,$,$,$,$,.NOTDEFINED.)")
    return e(f"IFCPRESENTATIONSTYLEASSIGNMENT(({e(f'IFCSURFACESTYLE($,.POSITIVE.,({rendering}))')}))")


# Colour on the shape: the plate's first operand is styled (Tekla style).
e(f"IFCSTYLEDITEM({plate},({surface_style(1.0, 0.898039215686275, 0.0)}),$)")

# 2. A chain of 24 bolt holes, one boolean per hole.
cur = ext(rect(1200, 300), 20)
hole = circle(11)
for i in range(24):
    x = -550 + (i % 12) * 100
    y = -80 if i < 12 else 80
    cur = e(f"IFCBOOLEANCLIPPINGRESULT(.DIFFERENCE.,{cur},{ext(hole, 40, a3((x, y, -10)))})")
add("IFCPLATE", "Plate with 24 holes", (3000, 0, 0), [cur])

# 3. Beam end cut by a sloped half space.
beam = ext(rect(200, 400), 3000)
plane = e(f"IFCPLANE({a3((0, 0, 2800), z=(0.3, 0, 1))})")
half = e(f"IFCHALFSPACESOLID({plane},.F.)")
add("IFCBEAM", "Beam with sloped end", (6000, 0, 0), [e(f"IFCBOOLEANCLIPPINGRESULT(.DIFFERENCE.,{beam},{half})")])

# 4. Column notched by a polygonal bounded half space.
col = ext(rect(300, 300), 2000)
poly = e(
    "IFCPOLYLINE(("
    + ",".join(pt(*q) for q in [(0, 0), (400, 0), (400, 400), (0, 400), (0, 0)])
    + "))"
)
plane2 = e(f"IFCPLANE({a3((0, 0, 1700))})")
pbhs = e(f"IFCPOLYGONALBOUNDEDHALFSPACE({plane2},.F.,{a3((0, 0, 0))},{poly})")
add("IFCCOLUMN", "Column with notch", (9000, 0, 0), [e(f"IFCBOOLEANCLIPPINGRESULT(.DIFFERENCE.,{col},{pbhs})")])

# 5. Wall with an opening (IfcRelVoidsElement), the opening flush with both faces.
wall, wall_place = add("IFCWALL", "Wall with opening", (0, 3000, 0), [ext(rect(4000, 200, (2000, 100)), 3000)], "SweptSolid")
op_place = e(f"IFCLOCALPLACEMENT({wall_place},{a3((1000, 0, 800))})")
op_rep = e(f"IFCSHAPEREPRESENTATION(#20,'Body','SweptSolid',({ext(rect(900, 200, (450, 100)), 1200)}))")
op_pds = e(f"IFCPRODUCTDEFINITIONSHAPE($,$,({op_rep}))")
opening = e(f"IFCOPENINGELEMENT('{guid()}',#5,'Opening',$,$,{op_place},{op_pds},$)")
e(f"IFCRELVOIDSELEMENT('{guid()}',#5,$,$,{wall},{opening})")

# Colour through the material: wall -> layer set usage -> material -> styled representation.
brick = e("IFCMATERIAL('Brick')")
layer = e(f"IFCMATERIALLAYER({brick},200.,$)")
lset = e(f"IFCMATERIALLAYERSET(({layer}),'Wall 200')")
usage = e(f"IFCMATERIALLAYERSETUSAGE({lset},.AXIS2.,.POSITIVE.,0.)")
e(f"IFCRELASSOCIATESMATERIAL('{guid()}',#5,$,$,({wall}),{usage})")
mat_item = e(f"IFCSTYLEDITEM($,({surface_style(0.8, 0.2, 0.1)}),$)")
mat_rep = e(f"IFCSTYLEDREPRESENTATION(#20,'Style','Material',({mat_item}))")
e(f"IFCMATERIALDEFINITIONREPRESENTATION($,$,({mat_rep}),{brick})")

# 6. Intersection and union.
ba = ext(rect(600, 600), 600)
bb = ext(circle(350), 800, a3((0, 0, -100)))
add("IFCBUILDINGELEMENTPROXY", "Intersection", (0, 6000, 0), [e(f"IFCBOOLEANRESULT(.INTERSECTION.,{ba},{bb})")])
ua = ext(rect(600, 200), 200)
ub = ext(rect(200, 600), 200, a3((0, 0, 100)))
add("IFCBUILDINGELEMENTPROXY", "Union", (3000, 6000, 0), [e(f"IFCBOOLEANRESULT(.UNION.,{ua},{ub})")])

# 7. Revolve by 0.5 rad (the project's angle unit is the radian).
lprof = e(f"IFCLSHAPEPROFILEDEF(.AREA.,'L120*80*10',{a2()},120.,80.,10.,11.,5.5,$,$,$)")
axis = e(f"IFCAXIS1PLACEMENT({pt(0, 3000, 0)},{d(1, 0, 0)})")
rev = e(f"IFCREVOLVEDAREASOLID({lprof},{a3()},{axis},0.5)")
add("IFCMEMBER", "Curved angle 0.5 rad", (6000, 6000, 0), [rev], "SweptSolid")

header = f"""ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');
FILE_NAME('cuts_ifc2x3.ifc','2026-01-01T00:00:00',(''),(''),'make_cut_test.py','','');
FILE_SCHEMA(('IFC2X3'));
ENDSEC;
DATA;
#1=IFCPERSON($,$,'Test',$,$,$,$,$);
#2=IFCORGANIZATION($,'Test',$,$,$);
#3=IFCPERSONANDORGANIZATION(#1,#2,$);
#4=IFCAPPLICATION(#2,'1','make_cut_test','make_cut_test');
#5=IFCOWNERHISTORY(#3,#4,$,.ADDED.,$,$,$,0);
#10=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
#11=IFCSIUNIT(*,.PLANEANGLEUNIT.,$,.RADIAN.);
#12=IFCMEASUREWITHUNIT(IFCRATIOMEASURE(0.0174532925199433),#11);
#13=IFCDIMENSIONALEXPONENTS(0,0,0,0,0,0,0);
#14=IFCCONVERSIONBASEDUNIT(#13,.PLANEANGLEUNIT.,'DEGREE',#12);
#15=IFCUNITASSIGNMENT((#10,#11));
#16=IFCCARTESIANPOINT((0.,0.,0.));
#17=IFCAXIS2PLACEMENT3D(#16,$,$);
#20=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#17,$);
#21=IFCPROJECT('{guid()}',#5,'Cuts',$,$,$,$,(#20),#15);
#30=IFCLOCALPLACEMENT($,#17);
#31=IFCSITE('{guid()}',#5,'Site',$,$,#30,$,$,.ELEMENT.,$,$,$,$,$);
#32=IFCBUILDING('{guid()}',#5,'Building',$,$,#30,$,$,.ELEMENT.,$,$,$);
#33=IFCBUILDINGSTOREY('{guid()}',#5,'Storey',$,$,#30,$,$,.ELEMENT.,0.);
#34=IFCRELAGGREGATES('{guid()}',#5,$,$,#21,(#31));
#35=IFCRELAGGREGATES('{guid()}',#5,$,$,#31,(#32));
#36=IFCRELAGGREGATES('{guid()}',#5,$,$,#32,(#33));
"""
lines.append(f"#{n[0] + 1}=IFCRELCONTAINEDINSPATIALSTRUCTURE('{guid()}',#5,$,$,({','.join(products)}),#33);")
with open(OUT, "w", newline="\n") as f:
    f.write(header + "\n".join(lines) + "\nENDSEC;\nEND-ISO-10303-21;\n")
print("wrote", OUT)

import ifcopenshell
import ifcopenshell.geom
import numpy as np

model = ifcopenshell.open(OUT)
s = ifcopenshell.geom.settings()
s.set("use-world-coords", True)
s.set("convert-back-units", True)
it = ifcopenshell.geom.iterator(s, model, multiprocessing.cpu_count())
rows = []
if it.initialize():
    while True:
        sh = it.get()
        el = model.by_id(sh.id)
        v = np.array(sh.geometry.verts).reshape(-1, 3)
        t = np.array(sh.geometry.faces).reshape(-1, 3)
        if len(t) and not el.is_a("IfcOpeningElement"):
            a, b, c = v[t[:, 0]] - v[0], v[t[:, 1]] - v[0], v[t[:, 2]] - v[0]
            vol = float(np.einsum("ij,ij->i", a, np.cross(b, c)).sum() / 6)
            rows.append([el.GlobalId, el.Name, *[f"{x:.4f}" for x in v.min(0)], *[f"{x:.4f}" for x in v.max(0)], f"{vol:.2f}"])
        if not it.next():
            break
rows.sort(key=lambda r: r[1])
with open(REF, "w", newline="\n") as f:
    csv.writer(f, lineterminator="\n").writerows(rows)
print("wrote", REF, len(rows), "elements")
for r in rows:
    print(r[1], r[-1])
