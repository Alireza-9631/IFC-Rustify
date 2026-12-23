//! 3D files for other programs.
use ifc_core::{geometry, gltf, Model};
use std::path::PathBuf;

fn number(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize
}

#[test]
fn whole_and_part() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let out = std::env::temp_dir().join(format!("ifc-gltf-{}.glb", std::process::id()));
    for name in ["styled_ifc4.ifc", "geometry_ifc2x3.ifc", "cuts_ifc2x3.ifc"] {
        let m = Model::open(&dir.join(name), &|_, _| {}).unwrap();
        let g = geometry::build(&m, &|_| {});
        let some = g.instances.iter().map(|i| i.product);
        let one = some.chain(g.inline.iter().map(|x| x.0)).next().unwrap();
        for only in [None, Some(one)] {
            let all = g.product_colors.iter().zip(0u32..);
            let colors = all
                .map(|(c, p)| only.is_none_or(|o| o == p).then_some(*c))
                .collect();
            let part = gltf::Part {
                model: &m,
                geometry: &g,
                place: Default::default(),
                colors,
            };
            let n = gltf::write(&out, &[part], g.unit, g.origin, &|_| {}).unwrap();
            match only {
                None => {
                    assert_eq!(n.triangles, g.triangles, "{name}");
                    assert_eq!(n.elements, g.products_with_geometry, "{name}");
                }
                Some(_) => assert_eq!(n.elements, 1, "{name}"),
            }
            let b = std::fs::read(&out).unwrap();
            assert_eq!((&b[..4], number(&b, 4)), (&b"glTF"[..], 2));
            assert_eq!((b.len(), b.len() as u64), (number(&b, 8), n.bytes));
            let json = number(&b, 12);
            assert_eq!(20 + json + 8 + number(&b, 20 + json), b.len());
            assert!(json % 4 == 0 && b.len() % 4 == 0);
            let text = std::str::from_utf8(&b[20..20 + json]).unwrap();
            let guid = &m.products[one as usize].guid.to_string();
            assert!(text.contains(guid) && text.trim_end().ends_with("}]}"));
        }
        let none = gltf::Part {
            model: &m,
            geometry: &g,
            place: Default::default(),
            colors: vec![None; m.products.len()],
        };
        assert!(gltf::write(&out, &[none], g.unit, g.origin, &|_| {}).is_err());
        // The file from before is still whole.
        assert!(std::fs::metadata(&out).unwrap().len() > 100);
    }
    std::fs::remove_file(&out).ok();
}
