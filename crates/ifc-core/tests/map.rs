//! Where the coordinates of a map are in a model.
use ifc_core::position::Space;
use ifc_core::Model;

fn check(schema: &str, line: &str) {
    let text = format!(
        "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nFILE_NAME('','',(''),(''),'','','');\n\
         FILE_SCHEMA(('{schema}'));\nENDSEC;\nDATA;\n{line}\nENDSEC;\nEND-ISO-10303-21;\n"
    );
    let name = format!("ifc-rustify-map-{}-{schema}.ifc", std::process::id());
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, text).unwrap();
    let m = Model::open(&path, &|_, _| {}).unwrap();
    let p = m.map_position().unwrap();
    // The model's X axis points to 30° on the map; 10 m along it from the zero point.
    let (s, c) = 30f64.to_radians().sin_cos();
    let map = glam::DVec3::new(652000.0 + 10.0 * c, 6862000.0 + 10.0 * s, 40.0);
    let space = Space {
        origin: [0.0; 3],
        unit: 0.001,
    };
    let q = p.matrix(space, 1.0, map.to_array()).w_axis.truncate();
    let off = (q - glam::DVec3::new(10_000.0, 0.0, 5_000.0)).length();
    assert!(off < 0.01, "{q}");
    std::fs::remove_file(&path).ok();
}

#[test]
fn conversion() {
    check(
        "IFC4",
        "#1=IFCMAPCONVERSION(#2,#3,652000.,6862000.,35.,0.8660254037844387,0.5,0.001);\n\
         #2=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-5,$,$);\n\
         #3=IFCPROJECTEDCRS('EPSG:2154',$,$,$,$,$,$);",
    );
}

#[test]
fn property_set() {
    check(
        "IFC2X3",
        "#1=IFCPROPERTYSET('0000000000000000000001',$,'ePSet_MapConversion',$,(#2,#3,#4,#5,#6));\n\
         #2=IFCPROPERTYSINGLEVALUE('Eastings',$,IFCLENGTHMEASURE(652000.),$);\n\
         #3=IFCPROPERTYSINGLEVALUE('Northings',$,IFCLENGTHMEASURE(6862000.),$);\n\
         #4=IFCPROPERTYSINGLEVALUE('OrthogonalHeight',$,IFCLENGTHMEASURE(35.),$);\n\
         #5=IFCPROPERTYSINGLEVALUE('XAxisAbscissa',$,IFCREAL(0.8660254037844387),$);\n\
         #6=IFCPROPERTYSINGLEVALUE('XAxisOrdinate',$,IFCREAL(0.5),$);",
    );
}
