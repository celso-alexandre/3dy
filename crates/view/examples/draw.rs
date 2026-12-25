use std::path::PathBuf;
use std::time::Instant;

use slicer_mcp::{Control, PictureRequest, Subject, default_machines};
use slicer_package::Package;
use slicer_view::picture::Painter;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let [file, output, subject, angles, marks, options @ ..] = &words[..] else {
        return Err("draw FILE OUTPUT all|plate|OBJECT_POSITION ANGLES|- MARKS|- [grid] [large] [zoom=...]".into());
    };
    let document = slicer_threemf::load(Package::read(&PathBuf::from(file))?)?.document;
    let list = |text: &String| text.split_whitespace().filter(|word| *word != "-").map(str::to_owned).collect::<Vec<_>>();
    let subject = match subject.as_str() {
        "all" => Subject::AllPlates,
        "plate" => Subject::Plate(document.plates[0].id.clone()),
        position => Subject::Object(document.objects.keys().nth(position.parse()?).ok_or("no such object")?.clone()),
    };
    let has = |option: &str| options.iter().any(|known| known == option);
    let request = PictureRequest {
        document,
        subject,
        angles: list(angles),
        zoom: options.iter().find_map(|option| option.strip_prefix("zoom=")).map(str::to_owned),
        marks: list(marks),
        layer: None,
        color_by: None,
        parts: options.iter().find_map(|option| option.strip_prefix("parts=")?.parse().ok()),
        grid: has("grid"),
        size: if has("large") { [1008, 1008] } else { [672, 504] },
    };
    let painter = Painter::new(default_machines());
    for pass in ["first", "again"] {
        let start = Instant::now();
        let drawn = painter.draw_with_map(&request, &Control::default()).map_err(|refusal| format!("{refusal:?}"))?;
        let time = start.elapsed().as_millis();
        println!("{pass}: {time} ms, {} KB, {} spots", drawn.picture.bytes.len() / 1024, drawn.map.legend.spots.len());
        std::fs::write(output, &drawn.picture.bytes)?;
    }
    Ok(())
}
