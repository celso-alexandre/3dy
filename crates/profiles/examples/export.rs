use std::path::Path;

use slicer_model::MachineId;
use slicer_package::Package;
use slicer_profiles::{Catalog, retarget};
use slicer_project::Carried;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [input, machine, output] = &arguments[..] else { return Err("usage: export INPUT MACHINE OUTPUT".into()) };
    let loaded = slicer_threemf::load(Package::read(Path::new(input))?)?;
    let mut document = slicer_project::adopt(loaded.document);
    let catalog = Catalog::installed()?;
    let target = catalog.target(&MachineId(machine.clone())).ok_or("unknown machine")?;
    for index in 0..document.plates.len() {
        let result = retarget(&document, &document.plates[index].id.clone(), target)?;
        document.profiles.extend(result.profiles);
        document.shelf = result.shelf.unwrap_or(document.shelf);
        document.plates[index].settings = result.settings;
        document.plates[index].machine = Some(result.machine);
    }
    let carried = Carried::default();
    slicer_threemf::save(
        &document,
        Some(&loaded.source),
        &|compatibility| slicer_project::write(&document, compatibility, &carried),
        Path::new(output),
    )?;
    Ok(())
}
