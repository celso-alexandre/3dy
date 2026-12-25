use std::path::Path;

use slicer_engine::{Cache, Cancel, Limits, Locks, OfficialEngines, Original, Pictures, Quiet, QuietDesk, Request, Slicer};
use slicer_model::MachineId;
use slicer_package::Package;
use slicer_profiles::{Catalog, retarget};

type Failure = Box<dyn std::error::Error>;

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, machine, height, folder] = &arguments[..] else { return Err("usage: pause FILE MACHINE HEIGHT FOLDER".into()) };
    let catalog = Catalog::installed()?;
    let target = catalog.target(&MachineId(machine.clone())).ok_or("unknown machine")?;
    let slicer = Slicer {
        engine: Box::new(OfficialEngines::installed()),
        locks: Locks::of_this_computer(),
        cache: Cache { folder: Path::new(folder).join("cache"), limit: 1 << 30 },
        journal: None,
        limits: Limits::default(),
        quiet: QuietDesk::at_any_moment(None),
    };
    let layer = |kind: u8, color: &str, code: &str| {
        format!("<layer top_z=\"{height}\" type=\"{kind}\" extruder=\"2\" color=\"{color}\" extra=\"{code}\" gcode=\"{code}\"/>")
    };
    let range = format!("<objects><object id=\"1\"><range min_z=\"0\" max_z=\"{height}\"><option opt_key=\"layer_height\">0.12</option></range></object></objects>");
    let changes = |inside: String| format!("<custom_gcodes_per_layer><plate><plate_info id=\"1\"/>{inside}<mode value=\"MultiAsSingle\"/></plate></custom_gcodes_per_layer>");
    let layers = "Metadata/custom_gcode_per_layer.xml";
    let cases = [
        ("plain", None),
        ("pause", Some((layers, changes(layer(1, "", "M400 U1"))))),
        ("layer color change", Some((layers, changes(layer(2, "#1EB45A", "tool_change"))))),
        ("custom code", Some((layers, changes(layer(4, "", "M117 hello"))))),
        ("height range", Some(("Metadata/layer_config_ranges.xml", range))),
    ];
    for (name, extra) in cases {
        let mut package = Package::read(Path::new(file))?;
        for entry in [layers, "Metadata/layer_config_ranges.xml"] {
            package.remove(entry);
        }
        if let Some((entry, text)) = extra {
            package.set(entry, format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{text}\n").into_bytes());
        }
        let loaded = slicer_threemf::load(package)?;
        let mut document = slicer_project::adopt(loaded.document);
        let id = document.plates[0].id.clone();
        let result = retarget(&document, &id, target)?;
        document.profiles.extend(result.profiles);
        document.plates[0].settings = result.settings;
        let own = slicer_profiles::own_commands(&document, &document.plates[0], &loaded.source.layer_codes(&document.plates[0]), target);
        slicer_profiles::use_file_commands(&own);
        let request = Request { document: &document, original: Original::File(&loaded.source), plate: &id, target };
        let (pictures, quiet) = (Pictures::default(), Quiet::default());
        let slice = std::thread::scope(|scope| {
            let quietly = scope.spawn(|| slicer.slice_quietly(request, &pictures, &quiet).map(|slice| slice.is_from_cache));
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let slice = slicer.slice(request, &pictures, &Cancel::default(), &mut |_| ());
            println!("{name}: quiet slice {:?}, promoted {}", quietly.join().ok(), quiet.is_promoted());
            slice
        })?;
        let text = std::fs::read_to_string(&slice.gcode)?;
        let moves = text.split("; EXECUTABLE_BLOCK_START").nth(1).unwrap_or(&text).split("; EXECUTABLE_BLOCK_END").next().unwrap_or_default();
        let count = |mark: &str| moves.lines().filter(|line| line.trim() == mark).count();
        let lines: Vec<&str> = moves.lines().collect();
        let paused: Vec<String> = (0..lines.len()).filter(|at| lines[*at].contains("PAUSE_PRINT")).map(|at| lines[at..(at + 3).min(lines.len())].join(" | ")).collect();
        let tools: Vec<u8> = slice.report.tools.iter().filter(|used| used.grams.total() > 0.5).map(|used| used.tool.slot.0 + 1).collect();
        println!("  from cache {}, {} layers, {} x M400 U1, {} x M117 hello, slots {tools:?}, {paused:?}", slice.is_from_cache, slice.report.layers, count("M400 U1"), count("M117 hello"));
    }
    Ok(())
}
