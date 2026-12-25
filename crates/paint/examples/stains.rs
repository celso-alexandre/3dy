use slicer_model::PartKind;
use slicer_paint::{Cleanup, Parts, Shades, Surface, canvas, clean, clean_with, main_shade};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for path in std::env::args().skip(1) {
        let Ok(package) = slicer_package::Package::read(std::path::Path::new(&path)) else { continue };
        let Ok(loaded) = slicer_threemf::load(package) else { continue };
        let scale = std::env::var("SCALE").ok().and_then(|scale| scale.parse().ok()).unwrap_or(1.0_f32);
        for object in loaded.document.objects.values() {
            let painted = object.parts.iter().filter(|part| part.kind == PartKind::Normal && !part.paint.color.is_empty());
            for part in painted {
                let surface = Surface::new(&part.mesh);
                let own = part.color.unwrap_or(object.color).0;
                let mut shades: Vec<Shades> = canvas::read(&surface, &part.paint.color);
                shades.iter_mut().flatten().filter(|shade| **shade == 0).for_each(|shade| *shade = own);
                let kind: Vec<u8> = shades.iter().map(main_shade).collect();
                let parts = Parts::new(&surface, Some(&kind));
                let usual = Cleanup::default();
                let area = scale * scale;
                let settings = Cleanup { speck: usual.speck / area, smooth: 0.0, thinnest: usual.thinnest / scale, least_thin: usual.least_thin / area, widen: false };
                let old = clean(&surface, &shades, &settings);
                let once = clean_with(&surface, &shades, &settings, Some(&parts));
                let again = clean_with(&surface, &once.shades, &settings, Some(&parts));
                let wide = clean(&surface, &once.shades, &Cleanup { speck: 0.0, widen: true, ..settings });
                let after = clean_with(&surface, &wide.shades, &settings, Some(&parts));
                println!("triangles {} specks {} with stains {} again {} thin {} after widening: specks {} thin {}", surface.centers.len(), old.specks.len(), once.specks.len(), again.specks.len(), once.thin.len(), after.specks.len(), after.thin.len());
                if let Some(file) = std::env::var_os("DUMP") {
                    let line = |face: usize| format!("{:?} {:?} {} {}\n", surface.centers[face], surface.normals[face], kind[face], main_shade(&wide.shades[face])).replace(['[', ']', ','], "");
                    std::fs::write(file, (0..kind.len()).map(line).collect::<String>())?;
                }
                for stain in once.specks.iter().filter(|speck| speck.area > settings.speck) {
                    println!("  stain color {} area {:.1} at {:.0?}", stain.color, stain.area, stain.center);
                }
            }
        }
    }
    Ok(())
}
