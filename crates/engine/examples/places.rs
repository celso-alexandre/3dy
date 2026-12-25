use std::collections::BTreeMap;
use std::path::Path;

use slicer_engine::gcode::{self, Kind};
use slicer_engine::{Cache, Cancel, Face, Limits, Locks, OfficialEngines, Original, Pictures, QuietDesk, Request, Slicer};
use slicer_package::Package;
use slicer_profiles::{Catalog, retarget};

type Failure = Box<dyn std::error::Error>;

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, plate, folder, machine, chosen @ ..] = &arguments[..] else { return Err("usage: places FILE PLATE FOLDER MACHINE [PLACE_OF_EACH_ROLL or -]...".into()) };
    let folder = Path::new(folder);
    std::fs::create_dir_all(folder)?;
    let catalog = Catalog::installed()?;
    let loaded = slicer_threemf::load(Package::read(Path::new(file))?)?;
    let mut document = match loaded.project {
        Some(project) => slicer_project::reconcile(loaded.document, &project, &loaded.evidence).document,
        None => slicer_project::adopt(loaded.document),
    };
    let index = plate.parse::<usize>()?.checked_sub(1).filter(|index| *index < document.plates.len()).ok_or("no such plate")?;
    let target = catalog.target(&slicer_model::MachineId(machine.clone())).ok_or("unknown machine")?;
    let id = document.plates[index].id.clone();
    let result = retarget(&document, &id, target)?;
    document.profiles.extend(result.profiles);
    document.plates[index].settings = result.settings;
    document.plates[index].machine = Some(result.machine);
    for (slot, place) in document.plates[index].settings.palette.iter_mut().zip(chosen) {
        slot.feeder_place = place.parse::<u8>().ok().and_then(|place| place.checked_sub(1));
    }
    let plate = &document.plates[index];
    let places = slicer_project::roll_places(&document, plate, target.machine.places.len());
    let used = slicer_project::used_slots(&document, plate);
    let slicer = Slicer {
        engine: Box::new(OfficialEngines::installed()),
        locks: Locks::of_this_computer(),
        cache: Cache { folder: folder.join("cache"), limit: 1 << 32 },
        journal: None,
        limits: Limits { threads: Some(2), ..Limits::default() },
        quiet: QuietDesk::default(),
    };
    let request = Request { document: &document, original: Original::File(&loaded.source), plate: &id, target };
    let points = slicer_engine::Job::new(request)?.shown().points.clone();
    let slice = slicer.slice(request, &Pictures::default(), &Cancel::default(), &mut |_| ())?;
    slice.export_package(&folder.join("plate.gcode.3mf"))?;
    let sliced = gcode::read(std::io::BufReader::new(std::fs::File::open(&slice.gcode)?))?;
    let mut hits: BTreeMap<u8, BTreeMap<u8, usize>> = BTreeMap::new();
    for point in &points {
        let [x, y, z] = point.at;
        let mut nearest: Option<(f64, u8)> = None;
        let is_printed = |kind: Kind| match point.face {
            Face::Side => matches!(kind, Kind::OuterWall | Kind::OverhangWall),
            Face::Top => kind == Kind::TopSurface,
            Face::Bottom => kind == Kind::BottomSurface,
        };
        let range = match point.face {
            Face::Side => -0.01..0.3,
            Face::Top => -0.25..0.15,
            Face::Bottom => 0.0..0.45,
        };
        for segment in sliced.segments.iter().filter(|segment| is_printed(segment.kind)) {
            if !range.contains(&(f64::from(segment.z) - z)) {
                continue;
            }
            let [from, to] = [segment.from, segment.to].map(|end| end.map(f64::from));
            let along = [to[0] - from[0], to[1] - from[1]];
            let length = along[0].powi(2) + along[1].powi(2);
            let share = if length > 0.0 { (((x - from[0]) * along[0] + (y - from[1]) * along[1]) / length).clamp(0.0, 1.0) } else { 0.0 };
            let distance = (x - from[0] - share * along[0]).hypot(y - from[1] - share * along[1]);
            if distance < 0.5 && nearest.is_none_or(|(known, _)| distance < known) {
                nearest = Some((distance, segment.tool));
            }
        }
        if let Some((_, tool)) = nearest {
            *hits.entry(point.place).or_default().entry(tool).or_default() += 1;
        }
    }
    println!("{} points, {} changes", points.len(), slice.report.color_changes);
    for (place, slot) in places.iter().enumerate() {
        let Some(slot) = slot.map(|slot| usize::from(slot.0)).filter(|slot| used.contains(slot)) else { continue };
        let color = plate.settings.palette[slot].color;
        let grams = slice.report.tools.get(place).map_or(0.0, |own| own.grams.total());
        let printed = hits.get(&(place as u8)).cloned().unwrap_or_default();
        println!("  {} = roll {} #{:02X}{:02X}{:02X}, {grams:.2} g, printed there by T {printed:?}", target.machine.places[place], slot + 1, color.red, color.green, color.blue);
    }
    for finding in &slice.report.findings {
        println!("  {finding:?}");
    }
    Ok(())
}
