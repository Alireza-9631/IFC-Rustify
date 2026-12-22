"""Writes the standard property set lists in crates/ifc-core/src/psets from the templates that come
with IfcOpenShell (names, value types and choices only). Dev-only: pip install ifcopenshell"""
import ifcopenshell, os, ifcopenshell.util.schema as u, sys
d=os.path.join(os.path.dirname(u.__file__),"schema")
out=os.path.dirname(os.path.dirname(os.path.abspath(__file__)))+"/crates/ifc-core/src/psets"; os.makedirs(out,exist_ok=True)
for f,o,sn in [("Pset_IFC2X3","ifc2x3","IFC2X3"),("Pset_IFC4_ADD2","ifc4","IFC4"),("Pset_IFC4X3","ifc4x3","IFC4X3_ADD2")]:
    m=ifcopenshell.open(os.path.join(d,f+".ifc")); sch=ifcopenshell.schema_by_name(sn)
    def known(t):
        try: sch.declaration_by_name(t); return True
        except Exception: return False
    lines=[];ns=np=bad=0
    for s in sorted(m.by_type("IfcPropertySetTemplate"),key=lambda s:s.Name or ""):
        if not s.Name or s.TemplateType in("PSET_PERFORMANCEDRIVEN","PSET_MATERIALDRIVEN","PSET_PROFILEDRIVEN"): continue
        ps=[]
        for p in s.HasPropertyTemplates or []:
            t=getattr(p,"TemplateType",None); n=p.Name
            if not n or "\t" in n: continue
            if t=="P_SINGLEVALUE" and p.PrimaryMeasureType:
                if not known(p.PrimaryMeasureType) or p.PrimaryMeasureType=="IfcComplexNumber": bad+=1; continue
                ps.append((n,p.PrimaryMeasureType))
            elif t=="P_ENUMERATEDVALUE" and p.Enumerators:
                v=[str(x.wrappedValue) for x in p.Enumerators.EnumerationValues]
                ps.append((n,"="+"|".join(v)))
            elif t and t.startswith("Q_"): ps.append((n,"#"+t[2:].capitalize()))
        ents=[e.strip() for e in (s.ApplicableEntity or "").split(",") if e.strip()]
        ents=[e for e in ents if known(e.split("/")[0])]
        if not ps or not ents: continue
        ns+=1; np+=len(ps)
        lines.append(f"{s.Name}\t{','.join(ents)}"); lines+= [f"\t{n}\t{t}" for n,t in ps]
    open(f"{out}/{o}.txt","w",newline="\n").write("\n".join(lines)+"\n")
    print(o,ns,np,bad)
