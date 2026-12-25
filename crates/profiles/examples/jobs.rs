use std::io::BufRead;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use slicer_editor::{Batch, Command, Editor, ErrorKind, Origin, UnitTarget};
use slicer_engine::{Cache, Cancel, Job, Limits, Locks, OfficialEngines, Original, Pictures, QuietDesk, Request, Slicer};
use slicer_mcp::{Measures, open_project, printer_catalog, printer_change};
use slicer_model::{Document, Machine, MachineId, PlateId};
use slicer_profiles::Target;

type Failure = Box<dyn std::error::Error>;

fn text(job: &Value, key: &str) -> Result<String, Failure> {
    Ok(job[key].as_str().ok_or_else(|| format!("no {key}"))?.to_owned())
}

fn suggested(editor: &Editor, plate: &PlateId, machines: &[Machine]) -> Result<MachineId, Failure> {
    let document = editor.document();
    let plate = document.plates.iter().find(|own| own.id == *plate).ok_or("no plate")?;
    let model = slicer_editor::effective(&document.profiles, &plate.settings.printer, "printer_model").ok_or("no model")?;
    let model = match model {
        slicer_model::SettingValue::One(text) => text.clone(),
        slicer_model::SettingValue::Many(texts) => texts.first().cloned().unwrap_or_default(),
    };
    let colors: std::collections::BTreeSet<_> =
        plate.placements.iter().flat_map(|placement| placement.color_map.values()).collect();
    let same = || machines.iter().filter(|machine| machine.printer_model == model);
    let found = same().find(|machine| machine.places.len() >= colors.len()).or_else(|| same().next_back());
    Ok(found.ok_or("no machine for this file")?.id.clone())
}

fn with_copies(document: &Document, plate: &PlateId, machines: &[Machine], how: &str) -> Result<Document, Failure> {
    let options = slicer_mcp::Options {
        machines: machines.to_vec(),
        prices: std::env::temp_dir().join("no-prices"),
        folders: slicer_mcp::Folders::new([]),
        outside: slicer_mcp::Outside::default(),
    };
    let mut workspace = slicer_mcp::Workspace::new(options)?;
    let tab = workspace.add_document(document.clone());
    let piece = document.plates.iter().find(|own| own.id == *plate).and_then(|own| own.placements.first()).ok_or("no piece")?;
    let holds = |unit: &&slicer_model::Unit| unit.members.iter().any(|member| member.object == piece.object);
    let unit = document.units.values().find(holds).ok_or("no unit")?.clone();
    let commands = if how == "fill" {
        workspace.fill_commands(&tab, &unit.id, plate).map_err(|problem| format!("{problem:?}"))?
    } else {
        let set = |positions| Command::SetUnitCount {
            name: None,
            unit: UnitTarget::OfObject(piece.object.clone().into()),
            count: unit.count.saturating_add(1).try_into().unwrap_or(std::num::NonZeroU32::MIN),
            positions,
        };
        let batch = Batch::new(Origin::Person, "", vec![set(Vec::new())]);
        let needed = workspace.tab_mut(&tab).ok_or("no tab")?.editor.dry_run(&batch).err().map(|error| *error.kind);
        match needed {
            Some(ErrorKind::PositionsNeeded { missing, .. }) => {
                let (mut commands, positions) = slicer_layout::make_room(document, machines, &missing, None, 0.0).map_err(|problem| format!("{problem:?}"))?;
                commands.push(set(positions));
                commands
            }
            _ => batch.commands,
        }
    };
    workspace.run(&tab, Batch::new(Origin::Person, how, commands)).ok_or("no tab")?.map_err(|error| format!("{:?}", error.kind))?;
    Ok(workspace.tab_mut(&tab).ok_or("no tab")?.editor.document().clone())
}

fn run(job: &Value) -> Result<Value, Failure> {
    let folder = PathBuf::from(text(job, "folder")?);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder)?;
    let mut opened = open_project(Path::new(&text(job, "file")?)).map_err(|error| format!("{error:?}"))?;
    let catalog = printer_catalog().map_err(|error| error.to_string())?;
    let machines = catalog.machines();
    opened.editor.set_machines(machines.clone());
    opened.editor.set_known_settings(slicer_mcp::Knowledge::standard().keys());
    let index = job["plate"].as_u64().unwrap_or(1) as usize - 1;
    let plate = opened.editor.document().plates.get(index).ok_or("no such plate")?.id.clone();
    let mut changes = Vec::new();
    let machine = match job["machine"].as_str() {
        Some(machine) => {
            let machine = MachineId(machine.to_owned());
            let document = opened.editor.document();
            let change = printer_change(document, &plate, &machine, &machines, Some(catalog), &mut Measures::default())
                .map_err(|error| format!("{error:?}"))?;
            if let Some(settings) = &change.settings {
                changes = settings.changes.iter().map(|change| format!("{change:?}")).collect();
            }
            let batch = Batch::new(Origin::Person, "printer", change.commands);
            opened.editor.run(batch).map_err(|error| format!("{:?}", error.kind))?;
            machine
        }
        None => suggested(&opened.editor, &plate, &machines)?,
    };
    let target: &Target = catalog.target(&machine).ok_or("no target")?;
    let family = Locks::of_this_computer();
    while !family.are_free() {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let slicer = Slicer {
        engine: Box::new(OfficialEngines::installed()),
        locks: Locks { others: Vec::new(), ..family },
        cache: Cache { folder: folder.join("cache"), limit: 1 << 32 },
        journal: None,
        limits: Limits::default(),
        quiet: QuietDesk::default(),
    };
    let document = match job["copies"].as_str() {
        Some(how) => with_copies(opened.editor.document(), &plate, &machines, how)?,
        None => opened.editor.document().clone(),
    };
    let document = &document;
    let request = Request { document, original: Original::of(opened.source.as_ref()), plate: &plate, target };
    if job["only_input"].as_bool() == Some(true) {
        let path = Job::new(request)?.write(request.original, &folder)?;
        let tower = document.plates.iter().find(|own| own.id == plate).and_then(|own| slicer_layout::towers(document, own));
        return Ok(json!({ "input": path, "tower": tower, "purge_raised": opened.purge_raised.len() }));
    }
    let slice = slicer.slice(request, &Pictures::default(), &Cancel::default(), &mut |_| ()).map_err(|problem| format!("{problem}"))?;
    let gcode = folder.join("plate_1.gcode");
    std::fs::copy(&slice.gcode, &gcode)?;
    let report = &slice.report;
    let tools: Vec<Value> = report
        .tools
        .iter()
        .map(|used| {
            let (color, grams) = (used.tool.color, used.grams);
            json!({
                "color": format!("#{:02X}{:02X}{:02X}", color.red, color.green, color.blue), "name": used.tool.name,
                "piece": grams.piece, "support": grams.support, "purge": grams.purge, "tower": grams.tower,
            })
        })
        .collect();
    std::fs::remove_dir_all(folder.join("cache"))?;
    Ok(json!({
        "machine": machine.0, "plates": document.plates.len(), "purge_raised": opened.purge_raised.len(),
        "warnings": opened.warnings.iter().map(|warning| format!("{warning:?}")).collect::<Vec<_>>(),
        "changes": changes, "tools": tools, "grams": report.grams(), "official_grams": report.official_grams,
        "seconds": report.seconds, "layers": report.layers, "color_changes": report.color_changes,
        "findings": report.findings.iter().map(|finding| format!("{finding:?}")).collect::<Vec<_>>(),
        "memory": report.peak_memory >> 20,
    }))
}

fn main() {
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(job) = serde_json::from_str::<Value>(&line) else { continue };
        let result = run(&job).unwrap_or_else(|error| json!({ "error": error.to_string() }));
        println!("{}", json!({ "id": job["id"], "result": result }));
    }
}
