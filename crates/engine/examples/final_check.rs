use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;
use slicer_engine::{Family, Material, Promise, ShownColors, before_printing, gcode};
use slicer_model::MachineId;
use slicer_package::Package;
use slicer_profiles::{A1_MINI, Catalog, KOBRA_X_ACE, Safety};

type Failure = Box<dyn std::error::Error>;

fn numbers(settings: &Value, key: &str) -> Vec<f64> {
    let cells = settings[key].as_array().cloned().unwrap_or_else(|| vec![settings[key].clone()]);
    cells.iter().filter_map(|cell| cell.as_str()?.trim().parse().ok()).collect()
}

fn check(path: &Path, catalog: &Catalog) -> Result<Option<String>, Failure> {
    let package = Package::read(path)?;
    if !package.contains("Metadata/plate_1.gcode") {
        return Ok(None);
    }
    let settings: Value = serde_json::from_slice(&package.bytes("Metadata/project_settings.config")?)?;
    let Some(family) = Family::of(settings["printer_model"].as_str().unwrap_or_default()) else { return Ok(None) };
    let name = if family == Family::Anycubic { KOBRA_X_ACE } else { A1_MINI };
    let safety = Safety::of(catalog.target(&MachineId(name.into())).ok_or("no profiles")?);
    let sliced = gcode::read(&package.bytes("Metadata/plate_1.gcode")?[..])?;
    let limits = numbers(&settings, "nozzle_temperature_range_low").into_iter().zip(numbers(&settings, "nozzle_temperature_range_high"));
    let materials: Vec<Material> = limits.map(|(low, high)| Material { name: "material".into(), range: Some([low, high]) }).collect();
    let cells = numbers(&settings, "flush_volumes_matrix");
    let side = (cells.len() as f64).sqrt() as usize;
    let colors: BTreeSet<u8> = sliced.colors_by_layer.iter().flatten().copied().collect();
    let plates = settings.as_object().into_iter().flat_map(|all| all.keys()).filter(|key| key.ends_with("plate_temp") || key.ends_with("plate_temp_initial_layer"));
    let beds = plates.flat_map(|key| numbers(&settings, key));
    let listed = settings["filament_colour"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|color| color.chars().take(7).collect::<String>());
    let promise = Promise {
        family,
        layers: sliced.layers.len(),
        pauses: sliced.pauses,
        colors: colors.into_iter().collect(),
        materials,
        purge: cells.chunks(side.max(1)).map(<[f64]>::to_vec).collect(),
        multiplier: numbers(&settings, "printer_flush_multiplier").first().copied().unwrap_or(1.0),
        hottest_nozzle: numbers(&settings, "nozzle_temperature_range_high").into_iter().fold(safety.official[0], f64::max),
        hottest_bed: beds.fold(safety.official[1], f64::max).min(safety.bed),
        area: safety.area,
        shown: ShownColors { places: listed.map(Some).collect(), ..ShownColors::default() },
    };
    Ok(Some(before_printing(path, &promise).err().map_or_else(|| "ok".to_owned(), |problem| problem.cause())))
}

fn main() -> Result<(), Failure> {
    let catalog = Catalog::installed()?;
    let (mut good, mut bad) = (0, 0);
    for line in std::io::stdin().lines() {
        let line = line?;
        let path = Path::new(&line);
        match check(path, &catalog) {
            Ok(Some(answer)) if answer == "ok" => good += 1,
            Ok(Some(answer)) => {
                bad += 1;
                println!("{}: {answer}", path.display());
            }
            Ok(None) => {}
            Err(error) => println!("unreadable: {error}"),
        }
    }
    println!("{good} good, {bad} with a fault");
    Ok(())
}
