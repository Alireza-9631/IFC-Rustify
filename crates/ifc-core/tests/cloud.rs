//! Point clouds that other programs wrote: `CLOUDS=folder cargo test --release --test cloud -- --ignored --nocapture`
use ifc_core::cloud;

#[test]
#[ignore]
fn files() {
    let dir = std::env::var("CLOUDS").expect("CLOUDS: a folder with point clouds");
    let mut all: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
    all.sort_by_key(|f| f.path());
    for f in all.iter().map(|f| f.path()) {
        let ext = f
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if !cloud::ENDINGS.contains(&ext.as_str()) {
            continue;
        }
        let t = std::time::Instant::now();
        let c = cloud::read(&f, 20_000_000, &|_| {}).unwrap();
        let b: Vec<f64> = (0..6)
            .map(|k| c.bounds[k] as f64 + c.origin[k % 3])
            .collect();
        let sum = c.points.iter().fold([0u64; 4], |s, p| {
            let v = [p.rgb[0], p.rgb[1], p.rgb[2], p.light];
            [0, 1, 2, 3].map(|k| s[k] + v[k] as u64)
        });
        println!(
            "{:8} {:9} of {:9} colour {:5} light {:5} {:.3?} mean {:.1?} {:.2} s",
            f.file_name().unwrap().to_string_lossy(),
            c.points.len(),
            c.total,
            c.has_color,
            c.has_light,
            b,
            sum.map(|s| s as f64 / c.points.len() as f64),
            t.elapsed().as_secs_f32()
        );
    }
}
