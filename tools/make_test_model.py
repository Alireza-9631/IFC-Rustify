"""Create a test IFC model (dev-only, needs `pip install ifcopenshell`).

    python tools/make_test_model.py out.ifc [--schema IFC4] [--per-storey 10] [--storeys 2]
"""
import argparse
import numpy as np
import ifcopenshell
import ifcopenshell.api as api
import ifcopenshell.api.aggregate, ifcopenshell.api.context, ifcopenshell.api.feature, ifcopenshell.api.geometry
import ifcopenshell.api.material, ifcopenshell.api.pset, ifcopenshell.api.root, ifcopenshell.api.spatial
import ifcopenshell.api.type, ifcopenshell.api.unit, ifcopenshell.api.owner, ifcopenshell.api.owner.settings

ap = argparse.ArgumentParser()
ap.add_argument("out")
ap.add_argument("--schema", default="IFC4")
ap.add_argument("--storeys", type=int, default=2)
ap.add_argument("--per-storey", type=int, default=5)
a = ap.parse_args()

f = ifcopenshell.file(schema=a.schema)
# Owner history (required by IFC2X3).
_person = api.owner.add_person(f)
_org = api.owner.add_organisation(f)
_user = api.owner.add_person_and_organisation(f, person=_person, organisation=_org)
_app = api.owner.add_application(f)
ifcopenshell.api.owner.settings.get_user = lambda f: _user
ifcopenshell.api.owner.settings.get_application = lambda f: _app
project = api.root.create_entity(f, ifc_class="IfcProject", name="Test project")
api.unit.assign_unit(f)
model_ctx = api.context.add_context(f, context_type="Model")
body = api.context.add_context(f, context_type="Model", context_identifier="Body", target_view="MODEL_VIEW", parent=model_ctx)
site = api.root.create_entity(f, ifc_class="IfcSite", name="Site")
building = api.root.create_entity(f, ifc_class="IfcBuilding", name="Building A")
api.aggregate.assign_object(f, products=[site], relating_object=project)
api.aggregate.assign_object(f, products=[building], relating_object=site)

concrete = api.material.add_material(f, name="Concrete")

# Furniture types with shared geometry (IfcMappedItem instances).
cube_v = [[(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0), (0, 0, 0.7), (1, 0, 0.7), (1, 1, 0.7), (0, 1, 0.7)]]
cube_f = [[(0, 3, 2, 1), (4, 5, 6, 7), (0, 1, 5, 4), (1, 2, 6, 5), (2, 3, 7, 6), (3, 0, 4, 7)]]
furn_cls = "IfcFurniture" if a.schema != "IFC2X3" else "IfcFurnishingElement"
type_cls = "IfcFurnitureType"
table_t = api.root.create_entity(f, ifc_class=type_cls, name="Table 1000")
api.geometry.assign_representation(f, product=table_t, representation=api.geometry.add_mesh_representation(f, context=body, vertices=cube_v, faces=cube_f))
tps = api.pset.add_pset(f, product=table_t, name="Pset_FurnitureTypeCommon")
api.pset.edit_pset(f, pset=tps, properties={"Reference": "T-1000"})

def place(p, x, y, z):
    m = np.eye(4)
    m[:3, 3] = (x, y, z)
    api.geometry.edit_object_placement(f, product=p, matrix=m)

for s in range(a.storeys):
    z = s * 3.0
    st = api.root.create_entity(f, ifc_class="IfcBuildingStorey", name=f"Level {s}")
    api.aggregate.assign_object(f, products=[st], relating_object=building)
    place(st, 0, 0, z)
    space = api.root.create_entity(f, ifc_class="IfcSpace", name=f"Room {s}.1")
    api.aggregate.assign_object(f, products=[space], relating_object=st)
    for i in range(a.per_storey):
        x = i * 6.0
        wall = api.root.create_entity(f, ifc_class="IfcWall", name=f"Wall {s}-{i}")
        wall.Tag = f"W{s}{i}"
        api.spatial.assign_container(f, products=[wall], relating_structure=st)
        place(wall, x, 0, z)
        api.geometry.assign_representation(f, product=wall, representation=api.geometry.add_wall_representation(f, context=body, length=5, height=3, thickness=0.2))
        api.material.assign_material(f, products=[wall], material=concrete)
        wp = api.pset.add_pset(f, product=wall, name="Pset_WallCommon")
        api.pset.edit_pset(f, pset=wp, properties={"IsExternal": True, "FireRating": "REI60"})
        # Opening with a window.
        op = api.root.create_entity(f, ifc_class="IfcOpeningElement", name="Opening")
        place(op, x + 1, -0.1, z + 1)
        api.geometry.assign_representation(f, product=op, representation=api.geometry.add_wall_representation(f, context=body, length=1, height=1, thickness=0.4))
        api.feature.add_feature(f, feature=op, element=wall)
        win = api.root.create_entity(f, ifc_class="IfcWindow", name="Window")
        api.spatial.assign_container(f, products=[win], relating_structure=st)
        place(win, x + 1, 0, z + 1)
        api.feature.add_filling(f, opening=op, element=win)
        # Furniture: two tables sharing the type geometry, one with its own pset.
        for k in range(2):
            t = api.root.create_entity(f, ifc_class=furn_cls, name=f"Table {s}-{i}-{k}")
            api.spatial.assign_container(f, products=[t], relating_structure=st)
            place(t, x + 1 + 2 * k, 2, z)
            api.type.assign_type(f, related_objects=[t], relating_type=table_t)
            fp = api.pset.add_pset(f, product=t, name="Pset_Custom")
            api.pset.edit_pset(f, pset=fp, properties={"Owner": f"Dept {k}", "Note": "it's café"})
    # A stair made of two flights (aggregation).
    stair = api.root.create_entity(f, ifc_class="IfcStair", name=f"Stair {s}")
    api.spatial.assign_container(f, products=[stair], relating_structure=st)
    place(stair, -3, 0, z)
    flights = []
    for k in range(2):
        fl = api.root.create_entity(f, ifc_class="IfcStairFlight", name=f"Flight {s}-{k}")
        place(fl, -3, k, z)
        api.geometry.assign_representation(f, product=fl, representation=api.geometry.add_wall_representation(f, context=body, length=1, height=1.5, thickness=1))
        flights.append(fl)
    api.aggregate.assign_object(f, products=flights, relating_object=stair)

f.write(a.out)
print("wrote", a.out, len(list(f)), "entities")
