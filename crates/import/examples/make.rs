use std::path::Path;

use slicer_editor::{Batch, Editor, Origin};
use slicer_import::{Cutting, Options, Pins, Plane, cut, open};
use slicer_profiles::Catalog;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let catalog = Catalog::installed().expect("catalog");
    let machines = catalog.machines();
    let target = catalog.targets.iter().find(|target| target.machine.id.0 == arguments[2]).expect("printer");
    let found = open(Path::new(&arguments[0]), &Options::new(target, &machines)).expect("opens");
    let mut editor = Editor::new(found.document);
    editor.set_machines(machines.clone());
    if arguments.get(3).is_some_and(|word| word == "cut") {
        let placement = editor.document().plates[0].placements[0].clone();
        let point = [placement.transform.0[9], placement.transform.0[10], found.report.size[2] / 2.0];
        let names = ["Lower", "Upper", "Pin"].map(str::to_owned);
        let cutting = Cutting { plane: Plane { point, normal: [0.0, 0.0, 1.0] }, pins: Some(Pins { count: 2, diameter: None }), lay: None, names, new_plate: "Rest".into() };
        let made = cut(editor.document(), &placement.id, &cutting, &machines).expect("cuts");
        println!("{:?}", made.report);
        editor.run(Batch::new(Origin::Person, "cut", made.commands)).expect("runs");
    }
    let project = |known: &_| slicer_project::write(editor.document(), known, &Default::default());
    slicer_threemf::save(editor.document(), None, &project, Path::new(&arguments[1])).expect("saves");
}
