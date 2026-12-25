use std::time::Instant;

use slicer_mcp::{
    Area, BrushAction, BrushRequest, CompareRequest, Control, PictureRequest, Pictures, Subject, default_machines, open_project,
};
use slicer_model::{ColorId, PartPaint};
use slicer_view::geometry::Geometry;
use slicer_view::picture::Painter;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for path in std::env::args().skip(1) {
        let start = Instant::now();
        let project = open_project(std::path::Path::new(&path)).map_err(|error| format!("{error:?}"))?;
        let document = project.editor.document().clone();
        println!("open {:?}", start.elapsed());
        for object in document.objects.values() {
            for part in &object.parts {
                let start = Instant::now();
                let geometry = Geometry::build(&part.mesh, &part.paint.color);
                println!("  part {} triangles, {} leaves: {:?}", part.mesh.triangles.len(), geometry.levels[0].regions.len(), start.elapsed());
            }
        }
        let painter = Painter::new(default_machines());
        for (name, angles, grid, marks, size) in [
            ("first", vec![], false, vec![], [672, 504]),
            ("again", vec![], false, vec![], [672, 504]),
            ("two angles, spots", vec!["front", "back"], true, vec!["spots"], [672, 504]),
            ("large", vec!["front"], true, vec![], [1344, 1008]),
        ] {
            let request = PictureRequest {
                document: document.clone(),
                subject: Subject::Plate(document.plates[0].id.clone()),
                angles: angles.into_iter().map(str::to_owned).collect(),
                zoom: None,
                marks: marks.into_iter().map(str::to_owned).collect(),
                layer: None,
                color_by: None,
                parts: None,
                grid,
                size,
            };
            let start = Instant::now();
            let drawn = painter.draw_with_map(&request, &Control::default()).map_err(|error| format!("{error:?}"))?;
            println!("  {name}: {:?}, {} bytes", start.elapsed(), drawn.picture.bytes.len());
            if name != "again" {
                continue;
            }
            let placement = document.plates[0].placements[0].clone();
            let object = document.objects[&placement.object].clone();
            let brush = BrushRequest {
                view: drawn.id.clone(),
                painted: object.clone(),
                object: object.clone(),
                placement,
                area: Area::At { pixel: [336.0, 250.0], millimeters: 2.5 },
                action: BrushAction::Stick { sticker: slicer_mcp::Sticker::Dot(ColorId(2)), wide: None, partner: slicer_mcp::Partner::Alone },
                only_on: Vec::new(),
            };
            let start = Instant::now();
            let brushed = painter.brush(&brush, &Control::default()).map_err(|problem| format!("{problem:?}"))?;
            println!("  dot: {:?}, {:?}", start.elapsed(), brushed.changed);
            let mut after = document.clone();
            for (part, paint) in brushed.parts {
                let part = &mut after.objects.get_mut(&object.id).ok_or("no object")?.parts[part];
                part.paint = std::sync::Arc::new(PartPaint { color: paint, ..PartPaint::clone(&part.paint) });
            }
            let compare = CompareRequest { before: document.clone(), after, object: object.id.clone(), view: Some(drawn.id), points: brushed.points };
            let start = Instant::now();
            painter.compare(&compare, &Control::default()).map_err(|error| format!("{error:?}"))?;
            println!("  before and after: {:?}", start.elapsed());
        }
    }
    Ok(())
}
