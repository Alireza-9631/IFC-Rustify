"""Generate the compact IFC schema tables embedded by ifc-core.

Dev-only tool: needs `pip install ifcopenshell`. The app itself has no Python dependency.
Output: crates/ifc-core/schema/<SCHEMA>.txt, one entity per line:
    NAME|SUPERTYPE|ABSTRACT|attr~optional~type;attr~optional~type;...
Only the entity's own explicit attributes are listed; inherited ones come from the supertype.
"""
import os
import ifcopenshell.ifcopenshell_wrapper as w

SCHEMAS = ["IFC2X3", "IFC4", "IFC4X3_ADD2"]
OUT = os.path.join(os.path.dirname(__file__), "..", "crates", "ifc-core", "schema")


def type_str(t):
    if isinstance(t, w.named_type):
        return t.declared_type().name()
    if isinstance(t, w.aggregation_type):
        b2 = t.bound2()
        return f"{t.type_of_aggregation_string().upper()} [{t.bound1()}:{'?' if b2 < 0 else b2}] OF {type_str(t.type_of_element())}"
    if isinstance(t, w.simple_type):
        return t.declared_type().upper()
    return "?"


for name in SCHEMAS:
    s = w.schema_by_name(name)
    lines = []
    for e in s.entities():
        sup = e.supertype().name() if e.supertype() else ""
        attrs = ";".join(
            f"{a.name()}~{int(a.optional())}~{type_str(a.type_of_attribute())}" for a in e.attributes()
        )
        lines.append(f"{e.name()}|{sup}|{int(e.is_abstract())}|{attrs}")
    path = os.path.join(OUT, f"{name}.txt")
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    print(name, len(lines), "entities ->", path)
