mod common;

use common::*;
use serde_json::json;
use slicer_mcp::*;
use slicer_model::*;

fn single(name: &str, size: [f32; 3]) -> (Object, Placement) {
    let made = document(1, block(size));
    let mut object = made.objects[&ObjectId("keychain".into())].clone();
    (object.id, object.name) = (ObjectId(name.into()), name.to_owned());
    let mut placement = made.plates[0].placements[0].clone();
    (placement.id, placement.object) = (PlacementId(format!("{name}-place")), object.id.clone());
    (object, placement)
}

fn project(plates: &[(&str, &[(&str, [f32; 3])])]) -> Document {
    let mut project = document(1, block([60.0, 40.0, 3.0]));
    let plate = project.plates[0].clone();
    (project.objects, project.plates) = (Default::default(), Vec::new());
    for (label, pieces) in plates {
        let mut own = Plate { id: PlateId((*label).to_owned()), label: (*label).to_owned(), machine: Some(MachineId("kobra_x".into())), placements: Vec::new(), ..plate.clone() };
        for (at, (name, size)) in pieces.iter().enumerate() {
            let (object, mut placement) = single(name, *size);
            placement.transform.0[10] += at as f64 * 70.0;
            project.objects.insert(object.id.clone(), object);
            own.placements.push(placement);
        }
        project.plates.push(own);
    }
    project
}

#[test]
fn a_project_made_again_with_several_new_plates_is_one_step_that_keeps_the_rest() {
    let folder = Folder::new();
    let old = project(&[("First", &[("cat", [60.0, 40.0, 3.0]), ("dog", [30.0, 20.0, 9.0])])]);
    let new = project(&[
        ("First", &[("cat", [60.0, 40.0, 5.0])]),
        ("Second", &[("bird", [12.0, 50.0, 7.0]), ("fish", [70.0, 11.0, 2.0])]),
        ("Third", &[("cow", [25.0, 25.0, 40.0])]),
    ]);
    write_ours(&old, &folder.files().join("old.3mf"));
    write_ours(&new, &folder.files().join("new.3mf"));
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "old"}));
    let before = app.document();
    let answer = claude.edit(&opened["rev"], json!([{"op": "replace", "piece": "all", "path": "new.3mf"}]));
    let after = app.document();
    let names = |plate: &Plate| {
        let mut names: Vec<String> = plate.placements.iter().map(|placement| after.objects[&placement.object].name.clone()).collect();
        names.sort();
        names
    };
    assert_eq!(after.plates.iter().map(names).collect::<Vec<_>>(), [vec!["cat", "dog"], vec!["bird", "fish"], vec!["cow"]], "{answer}");
    let height = |name: &str| {
        let object = after.objects.values().find(|object| object.name == name).expect("there");
        let shape = &after.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.object == object.id).expect("placed").transform.0;
        let heights = object.parts[0].mesh.vertices.iter().map(|vertex| (0..3).map(|row| f64::from(vertex[row]) * shape[row * 3 + 2]).sum::<f64>());
        let [low, high] = heights.fold([f64::MAX, f64::MIN], |[low, high], own| [low.min(own), high.max(own)]);
        high - low
    };
    assert!((height("cat") - 5.0).abs() < 0.01 && (height("dog") - 9.0).abs() < 0.01, "{answer}");
    assert!(answer.to_string().contains("dog"), "what stays is told: {answer}");
    claude.ok("history", json!({"do": "undo"}));
    assert_eq!(app.document(), before);
}
