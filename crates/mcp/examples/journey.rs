use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use slicer_editor::{Batch, Command, Origin, unit_report};
use slicer_import::{Cutting, Into, Pins, Plane, best_side, cut, join};
use slicer_layout::overlapping;
use slicer_mcp::{Folders, Options, Outside, Workspace, default_machines, open_project, open_project_for, printer_catalog};
use slicer_model::{Document, MachineId, Mesh, Object, PartKind, PartPaint, Placement, PlateId};
use slicer_paint::{Pull, Stroke, Surface, canvas, finish_changes, finished, main_shade, open_to, painted, spread};

type Problem = Box<dyn Error>;

fn area([a, b, c]: [[f64; 3]; 3]) -> f64 {
    let (u, v): ([f64; 3], [f64; 3]) = (std::array::from_fn(|axis| b[axis] - a[axis]), std::array::from_fn(|axis| c[axis] - a[axis]));
    [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]].iter().map(|value| value * value).sum::<f64>().sqrt() / 2.0
}

fn placed(mesh: &Mesh, transforms: [&[f64; 12]; 2]) -> Vec<[f64; 3]> {
    let turn = |[x, y, z]: [f64; 3], by: &[f64; 12]| std::array::from_fn(|axis| x * by[axis] + y * by[3 + axis] + z * by[6 + axis] + by[9 + axis]);
    mesh.vertices.iter().map(|vertex| turn(turn(vertex.map(f64::from), transforms[0]), transforms[1])).collect()
}

fn describe_piece(document: &Document, plate: usize, placement: &Placement) -> String {
    let Some(object) = document.objects.get(&placement.object) else { return "missing".to_owned() };
    let palette = &document.plates[plate].settings.palette;
    let mut colors: BTreeMap<String, f64> = BTreeMap::new();
    let (mut low, mut high, mut triangles) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3], 0);
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for part in &object.parts {
        *kinds.entry(format!("{:?}", part.kind)).or_default() += 1;
        if part.kind != PartKind::Normal {
            continue;
        }
        let points = placed(&part.mesh, [&part.transform.0, &placement.transform.0]);
        for point in &points {
            (0..3).for_each(|axis| (low[axis], high[axis]) = (low[axis].min(point[axis]), high[axis].max(point[axis])));
        }
        triangles += part.mesh.triangles.len();
        let surface = Surface::new(&part.mesh);
        let base = part.color.filter(|color| color.0 != 0).unwrap_or(object.color).0;
        for (face, quarters) in finished(&surface, &part.paint.finished).iter().enumerate().filter(|(_, quarters)| **quarters != 0) {
            let corners = surface.corners[face].map(|vertex| surface.vertices[vertex as usize].map(f64::from));
            *colors.entry("finished".to_owned()).or_default() += area(corners) * f64::from(quarters.count_ones()) / 4.0;
        }
        for (face, shades) in canvas::read(&surface, &part.paint.color).iter().enumerate() {
            let corners = surface.corners[face].map(|vertex| surface.vertices[vertex as usize].map(f64::from));
            for shade in shades {
                let color = slicer_model::ColorId(if *shade == 0 { base } else { *shade });
                let slot = placement.color_map.get(&color).and_then(|slot| palette.get(usize::from(slot.0)));
                let name = slot.map_or("none".to_owned(), |slot| format!("{:02x}{:02x}{:02x}", slot.color.red, slot.color.green, slot.color.blue));
                *colors.entry(name).or_default() += area(corners) / 4.0;
            }
        }
    }
    let colors: Vec<String> = colors.iter().filter(|(_, area)| **area > 0.5).map(|(name, area)| format!("{name}={area:.0}")).collect();
    let size: [f64; 3] = std::array::from_fn(|axis| high[axis] - low[axis]);
    format!("at {:.1} {:.1} {:.2} size {:.1} {:.1} {:.1} triangles {triangles} parts {kinds:?} own settings {:?} colors {}", low[0], low[1], low[2], size[0], size[1], size[2], object.overrides, colors.join(" "))
}

fn describe(document: &Document) -> Vec<String> {
    let mut lines = Vec::new();
    for (index, plate) in document.plates.iter().enumerate() {
        let settings = &plate.settings;
        let colors: Vec<String> = settings.palette.iter().map(|slot| format!("{:02x}{:02x}{:02x}@{:?}", slot.color.red, slot.color.green, slot.color.blue, slot.feeder_place)).collect();
        lines.push(format!("plate {} {:?} {:?} printer {} process {} changes {:?} colors {}", index + 1, plate.label, plate.machine, settings.printer.profile.0, settings.process.profile.0, settings.process.changes, colors.join(" ")));
        lines.push(format!("plate {} purge {:?} {:?}", index + 1, settings.purge.multiplier, settings.purge.volumes));
        let mut pieces: Vec<String> = plate.placements.iter().map(|placement| format!("plate {} {} {}", index + 1, document.objects.get(&placement.object).map_or("", |object| &object.name), describe_piece(document, index, placement))).collect();
        pieces.sort();
        lines.extend(pieces);
    }
    lines.push(format!("outside the plates {}", document.unplaced.len()));
    for unit in unit_report(document) {
        lines.push(format!("unit count {} members {:?}", unit.count, unit.members.iter().map(|member| (document.objects.get(&member.object).map(|object| object.name.clone()), member.missing, member.loose)).collect::<Vec<_>>()));
    }
    lines.sort();
    lines
}

fn compare(ours: &Path, theirs: &Path) -> Result<usize, Problem> {
    let open = |path: &Path| open_project(path).map_err(|error| format!("{}: {error:?}", path.display()));
    let (first, second) = (open(ours)?, open(theirs)?);
    println!("notices {:?}\nwarnings {:?}", second.notices, second.warnings);
    let (before, after) = (describe(first.editor.document()), describe(second.editor.document()));
    let (gone, new): (Vec<_>, Vec<_>) = (before.iter().filter(|line| !after.contains(line)).collect(), after.iter().filter(|line| !before.contains(line)).collect());
    gone.iter().for_each(|line| println!("- {line}"));
    new.iter().for_each(|line| println!("+ {line}"));
    println!("{} lines the same, {} gone, {} new", before.len() - gone.len(), gone.len(), new.len());
    Ok(gone.len() + new.len())
}

struct Journey {
    workspace: Workspace,
    tab: String,
}

impl Journey {
    fn document(&self) -> &Document {
        self.workspace.tabs()[0].editor.document()
    }

    fn step(&mut self, name: &str, commands: Vec<Command>) -> Result<(), Problem> {
        let count = commands.len();
        let done = self.workspace.run(&self.tab, Batch::new(Origin::Person, name, commands)).ok_or("no tab")?;
        done.map_err(|error| format!("{name}: {error}"))?;
        let document = self.document();
        let pieces: Vec<usize> = document.plates.iter().map(|plate| plate.placements.len()).collect();
        let touching: usize = document.plates.iter().map(|plate| overlapping(document, &plate.id).len()).sum();
        let placed = |object: &slicer_model::ObjectId| document.plates.iter().flat_map(|plate| &plate.placements).any(|placement| placement.object == *object);
        let lonely = document.objects.keys().filter(|object| !placed(object)).count();
        if lonely > 0 {
            println!("{name}: {lonely} objects without a piece on a plate");
        }
        println!("{name}: {count} commands, pieces per plate {pieces:?}, crossing {touching}, problems {:?}", self.workspace.tabs()[0].editor.problems());
        Ok(())
    }

    fn tallest(&self, plate: usize) -> Option<&Placement> {
        let height = |placement: &&Placement| {
            let object = self.document().objects.get(&placement.object)?;
            let points = object.parts.iter().filter(|part| part.kind == PartKind::Normal).flat_map(|part| placed(&part.mesh, [&part.transform.0, &placement.transform.0]));
            Some((points.fold(0.0, |high: f64, point| high.max(point[2])) * 1000.0) as i64)
        };
        self.document().plates.get(plate)?.placements.iter().max_by_key(height)
    }
}

fn paint(document: &Document, placement: &Placement, object: &Object) -> Option<Command> {
    let part = object.parts.iter().filter(|part| part.kind == PartKind::Normal).max_by_key(|part| part.mesh.triangles.len())?;
    let surface = Surface::new(&part.mesh);
    let base = part.color.filter(|color| color.0 != 0).unwrap_or(object.color).0;
    let raw = canvas::read(&surface, &part.paint.color);
    let filled: Vec<_> = raw.iter().map(|shades| shades.map(|shade| if shade == 0 { base } else { shade })).collect();
    let color = placement.color_map.keys().find(|color| color.0 != 0 && color.0 != base)?.0;
    let front = (0..surface.centers.len()).min_by(|a, b| surface.centers[*a][1].total_cmp(&surface.centers[*b][1]))?;
    let stroke = Stroke { points: vec![(front as u32, surface.centers[front])], radius: 6.0, color };
    let mut shades = raw.clone();
    let changes = spread(&surface, &filled, &stroke, &Pull::default());
    println!("painted {} faces with color {color}", changes.len());
    changes.into_iter().for_each(|(face, new)| shades[face as usize] = new);
    let paint = canvas::write(&surface, &shades, &raw, &part.paint.color);
    let colors = canvas::read(&surface, &paint).into_iter().flatten().map(|shade| slicer_model::ColorId(if shade == 0 { base } else { shade })).collect();
    let _ = document;
    Some(Command::ApplyPaint { object: object.id.clone().into(), part: part.id.clone().into(), paint: Arc::new(PartPaint { finished: finish_changes(&surface, &part.paint.color, &paint, &part.paint.finished), color: paint, ..PartPaint::clone(&part.paint) }), colors })
}

fn paint_further(mut journey: Journey) -> Result<Journey, Problem> {
    let marked = |object: &Object| object.parts.iter().position(|part| !part.paint.finished.is_empty());
    let document = journey.document();
    let (object, index) = document.objects.values().find_map(|object| Some((object, marked(object)?))).ok_or("the finished paint was not marked")?;
    let part = &object.parts[index];
    let surface = Surface::new(&part.mesh);
    let base = part.color.filter(|color| color.0 != 0).unwrap_or(object.color).0;
    let raw = canvas::read(&surface, &part.paint.color);
    let filled: Vec<_> = raw.iter().map(|shades| shades.map(|shade| if shade == 0 { base } else { shade })).collect();
    let meant = finished(&surface, &part.paint.finished);
    let clicked = meant.iter().position(|quarters| *quarters == 0).ok_or("everything is finished")?;
    let kept = meant.iter().position(|quarters| *quarters == 15).ok_or("nothing is finished")?;
    let other = filled.iter().map(main_shade).find(|shade| *shade != main_shade(&filled[clicked]) && *shade != main_shade(&filled[kept])).ok_or("too few colors")?;
    let open = open_to(&surface, &filled, &meant, &[], clicked as u32);
    let after: Vec<_> = filled.iter().zip(&open).map(|(before, open)| painted(before, other, *open)).collect();
    let lost = filled.iter().zip(&after).zip(&meant).map(|((before, after), meant)| (0..4).filter(|quarter| meant & 1 << quarter != 0 && before[*quarter] != after[*quarter]).count()).sum::<usize>();
    let color = canvas::write(&surface, &after, &filled, &part.paint.color);
    let finished = finish_changes(&surface, &part.paint.color, &color, &part.paint.finished);
    let colors = after.iter().flatten().map(|shade| slicer_model::ColorId(*shade)).collect();
    let command = Command::ApplyPaint { object: object.id.clone().into(), part: part.id.clone().into(), paint: Arc::new(PartPaint { color, finished, ..PartPaint::clone(&part.paint) }), colors };
    let before = Document::clone(document);
    println!("painted everything else, finished parts lost: {lost}");
    journey.step("paint further", vec![command])?;
    let tab = journey.tab.clone();
    let editor = &mut journey.workspace.tab_mut(&tab).ok_or("no tab")?.editor;
    editor.undo(Origin::Person).map_err(|error| format!("{error}"))?;
    println!("one undo gives back the same document: {}", editor.document().objects == before.objects && editor.document().plates == before.plates);
    editor.redo(Origin::Person).map_err(|error| format!("{error}"))?;
    Ok(journey)
}

fn make(textured: &Path, painted: &Path, output: &Path) -> Result<(), Problem> {
    let catalog = printer_catalog().map_err(|error| format!("{error}"))?;
    let machine = MachineId("kobra_x7".to_owned());
    let target = catalog.target(&machine).ok_or("no printer")?;
    let machines = default_machines();
    let opened = open_project_for(textured, Some(&machine)).map_err(|error| format!("{error:?}"))?;
    println!("imported {:?}", opened.imported);
    let prices = output.with_extension("prices");
    let mut workspace = Workspace::new(Options { machines: machines.clone(), prices, folders: Folders::default(), outside: Outside::default() })?;
    let tab = workspace.add_document(opened.editor.document().clone());
    let mut journey = Journey { workspace, tab };
    let first = journey.document().plates[0].id.clone();
    let other = open_project_for(painted, Some(&machine)).map_err(|error| format!("{error:?}"))?;
    let joined = join(journey.document(), other.editor.document(), &Into::NewPlates, Some(target), &machines).map_err(|problem| format!("{problem:?}"))?;
    println!("carried {:?}", joined.carried);
    journey.step("join on new plates", joined.commands)?;
    let small = joined_small(&journey, &first, other.editor.document(), target, &machines)?;
    journey.step("join on the plate", small)?;

    let piece = journey.tallest(0).ok_or("no piece")?.id.clone();
    let (lay, _) = best_side(journey.document(), &piece).ok_or("no side")?;
    journey.step("lay flat", vec![lay])?;

    let piece = journey.tallest(0).ok_or("no piece")?.clone();
    let object = journey.document().objects[&piece.object].clone();
    let points: Vec<[f64; 3]> = object.parts.iter().filter(|part| part.kind == PartKind::Normal).flat_map(|part| placed(&part.mesh, [&part.transform.0, &piece.transform.0])).collect();
    let middle = |axis: usize| (points.iter().map(|point| point[axis]).fold(f64::MIN, f64::max) + points.iter().map(|point| point[axis]).fold(f64::MAX, f64::min)) / 2.0;
    let plane = Plane { point: [middle(0), middle(1), middle(2)], normal: [0.0, 0.0, 1.0] };
    let cutting = Cutting { plane, pins: Some(Pins { count: 2, diameter: None }), lay: None, names: ["lower", "upper", "pin"].map(str::to_owned), new_plate: "rest".to_owned() };
    let found = cut(journey.document(), &piece.id, &cutting, &machines).map_err(|problem| format!("{problem:?}"))?;
    println!("cut {:?}", found.report);
    journey.step("cut with pins", found.commands)?;

    let piece = journey.tallest(1).ok_or("no painted piece")?.clone();
    let object = journey.document().objects[&piece.object].clone();
    let command = paint(journey.document(), &piece, &object).ok_or("nothing to paint")?;
    journey.step("paint", vec![command])?;

    let commands = journey.workspace.split_plate(&journey.tab.clone(), &first).map_err(|refusal| refusal.words())?;
    journey.step("split into plates", commands)?;

    let tab = journey.tab.clone();
    let whole = |document: &Document| {
        let unit = document.units.values().find(|unit| unit.members.len() == 1)?;
        let holds = |plate: &&slicer_model::Plate| plate.placements.iter().any(|placement| placement.object == unit.members[0].object);
        Some((unit.id.clone(), document.plates.iter().find(holds)?.id.clone()))
    };
    if let Some((unit, plate)) = whole(journey.document()) {
        let commands = journey.workspace.fill_commands(&tab, &unit, &plate).map_err(|problem| format!("{problem:?}"))?;
        journey.step("fill", commands)?;
    }
    let shared = journey.document().units.values().find(|unit| unit.members.len() > 1).map(|unit| unit.id.clone());
    if let Some(unit) = shared {
        let members: Vec<_> = journey.document().units[&unit].members.iter().map(|member| member.object.clone()).collect();
        let on = |plate: &&slicer_model::Plate| plate.placements.iter().any(|placement| members.contains(&placement.object));
        let plate = journey.document().plates.iter().find(on).ok_or("no plate")?.id.clone();
        println!("loose pieces offered: {:?}", journey.workspace.loose_that_fit(&tab, &unit, &plate));
        let commands = members.iter().find_map(|member| journey.workspace.loose_commands(&tab, &unit, &plate, &[(member.clone(), 1)]).ok());
        journey.step("loose piece", commands.ok_or("no room for a loose piece")?)?;
    }
    let document = journey.document();
    let project = |compatibility: &_| slicer_project::write(document, compatibility, &opened.carried);
    slicer_threemf::save(document, None, &project, output)?;
    let kept = output.with_extension("txt");
    let before = describe(document);
    std::fs::write(&kept, before.join("\n"))?;
    let again = open_project(output).map_err(|error| format!("{error:?}"))?;
    let after = describe(again.editor.document());
    println!("reopened: notices {:?} warnings {:?}", again.notices, again.warnings);
    before.iter().filter(|line| !after.contains(line)).for_each(|line| println!("- {line}"));
    after.iter().filter(|line| !before.contains(line)).for_each(|line| println!("+ {line}"));
    let mut workspace = Workspace::new(Options { machines: machines.clone(), prices: output.with_extension("prices"), folders: Folders::default(), outside: Outside::default() })?;
    let tab = workspace.add_document(again.editor.document().clone());
    let further = paint_further(Journey { workspace, tab })?;
    let painted_again = output.with_extension("further.3mf");
    let project = |compatibility: &_| slicer_project::write(further.document(), compatibility, &again.carried);
    slicer_threemf::save(further.document(), again.source.as_ref(), &project, &painted_again)?;
    let last = open_project(&painted_again).map_err(|error| format!("{error:?}"))?;
    let (before, after) = (describe(further.document()), describe(last.editor.document()));
    println!("painted further, saved and reopened: {} of {} lines the same, notices {:?}", before.iter().filter(|line| after.contains(line)).count(), before.len(), last.notices);
    let twice = output.with_extension("again.3mf");
    let project = |compatibility: &_| slicer_project::write(again.editor.document(), compatibility, &again.carried);
    slicer_threemf::save(again.editor.document(), again.source.as_ref(), &project, &twice)?;
    println!("saved again:");
    compare(output, &twice)?;
    Ok(())
}

fn joined_small(journey: &Journey, plate: &PlateId, other: &Document, target: &slicer_profiles::Target, machines: &[slicer_model::Machine]) -> Result<Vec<Command>, Problem> {
    let mut one = other.clone();
    one.plates.truncate(1);
    one.plates[0].placements.truncate(1);
    let object = one.plates[0].placements.first().ok_or("no piece to join")?.object.clone();
    one.objects.retain(|id, _| *id == object);
    one.unplaced.clear();
    one.units.retain(|_, unit| unit.members.iter().all(|member| member.object == object));
    one.units.values_mut().for_each(|unit| unit.count = 1);
    let joined = join(journey.document(), &one, &Into::Plate(plate.clone()), Some(target), machines).map_err(|problem| format!("{problem:?}"))?;
    println!("carried {:?}", joined.carried);
    Ok(joined.commands)
}

fn main() -> Result<(), Problem> {
    let arguments: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    match &arguments[..] {
        [textured, painted, output] => make(textured, painted, output),
        [ours, theirs] => compare(ours, theirs).map(|_| ()),
        _ => Err("usage: journey TEXTURED.obj PAINTED.3mf OUTPUT.3mf, or journey OURS.3mf THEIRS.3mf".into()),
    }
}
