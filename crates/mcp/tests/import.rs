mod common;

use common::*;
use serde_json::json;
use std::path::Path;

use slicer_mcp::{DoubtfulSize, doubtful_size, open_to_add, Outside, WindowEvent, free_name, open_project, open_project_for};
use slicer_model::MachineId;

fn write_block(folder: &Path) -> std::path::PathBuf {
    write_cube(folder, "Bloco.stl", 20.0)
}

fn write_cube(folder: &Path, name: &str, side: f32) -> std::path::PathBuf {
    let corner = |corner: usize| [corner & 1, corner >> 1 & 1, corner >> 2].map(|value| value as f32 * side);
    let faces = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let mut bytes = vec![0; 80];
    bytes.extend(12u32.to_le_bytes());
    for triangle in faces.iter().flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]]) {
        bytes.extend([0; 12]);
        triangle.map(corner).iter().flatten().for_each(|value| bytes.extend(value.to_le_bytes()));
        bytes.extend([0; 2]);
    }
    let path = folder.join(name);
    std::fs::write(&path, bytes).expect("written");
    path
}

#[test]
fn an_stl_opens_as_a_project_of_the_chosen_printer_and_never_overwrites_itself() {
    let Ok(catalog) = slicer_mcp::printer_catalog() else { return };
    let folder = std::env::temp_dir().join(format!("slicer-import-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("folder");
    let path = write_block(&folder);
    for target in &catalog.targets {
        let opened = open_project_for(&path, Some(&target.machine.id)).expect("opens");
        let plate = &opened.editor.document().plates[0];
        assert_eq!(plate.machine.as_ref(), Some(&target.machine.id));
        assert!(!opened.has_project && opened.source.is_none() && opened.imported.is_some());
    }
    let unknown = open_project_for(&path, Some(&MachineId("other".into()))).expect("opens");
    assert_eq!(unknown.editor.document().plates[0].machine.as_ref(), Some(&catalog.targets[0].machine.id));
    assert_eq!(free_name(&path), folder.join("Bloco.3mf"));

    let opened = open_project(&path).expect("opens");
    let project = |known: &_| slicer_project::write(opened.editor.document(), known, &opened.carried);
    let target = free_name(&opened.path);
    slicer_threemf::save(opened.editor.document(), None, &project, &target).expect("saved");
    let again = open_project(&target).expect("reopens");
    assert!(again.has_project && again.imported.is_none());
    let (first, second) = (opened.editor.document(), again.editor.document());
    assert_eq!((first.plates[0].settings.clone(), first.plates[0].machine.clone()), (second.plates[0].settings.clone(), second.plates[0].machine.clone()));
    assert!(std::fs::read(&path).expect("still there").len() == 84 + 600);
    std::fs::remove_dir_all(&folder).expect("removed");
}

#[test]
fn claude_and_the_window_open_an_stl_and_saving_makes_a_new_file() {
    if slicer_mcp::printer_catalog().is_err() {
        return;
    }
    let folder = Folder::new();
    let path = write_block(&folder.files());
    let before = std::fs::read(&path).expect("read");
    let app = App::new(&folder, Outside::default(), quick());
    let mut client = Client::new(&folder, true);
    let opened = client.ok("open_document", json!({"path": "Bloco.stl", "machine": "a1_mini"}));
    assert_eq!((&opened["imported"]["units_guessed"], &opened["imported"]["size_mm"]), (&json!("mm"), &json!([20.0, 20.0, 20.0])), "{opened}");
    let tab = app.with(|workspace| workspace.active().expect("tab").id.clone());
    app.desk(move |desk| desk.save(&tab, None, true));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let saved = loop {
        let ended = app.with(|workspace| workspace.take_events().into_iter().find(|event| matches!(event, WindowEvent::Saved { .. } | WindowEvent::SaveFailed { .. })));
        if let Some(event) = ended {
            break event;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    assert!(matches!(&saved, WindowEvent::Saved { path, .. } if path.ends_with("Bloco.3mf")), "{saved:?}");
    assert_eq!(std::fs::read(&path).expect("read"), before);
}

#[test]
fn a_small_part_added_to_a_plate_stays_small_and_every_doubt_is_told() {
    if slicer_mcp::printer_catalog().is_err() {
        return;
    }
    let folder = Folder::new();
    let eye = write_cube(&folder.files(), "eye.stl", 1.5);
    let longest = |opened: &slicer_mcp::Opened| opened.imported.as_ref().expect("a report").size.into_iter().fold(0.0, f64::max);
    assert!((longest(&open_project_for(&eye, None).expect("opens")) - 38.1).abs() < 0.01);
    let added = open_to_add(&eye, None).expect("opens");
    assert_eq!((longest(&added), doubtful_size(&added)), (1.5, Some(DoubtfulSize::Small(1.5))));
    let meters = open_to_add(&write_cube(&folder.files(), "meters.stl", 0.05), None).expect("opens");
    assert!(matches!(doubtful_size(&meters), Some(DoubtfulSize::Guessed(size)) if (size - 50.0).abs() < 0.01));
    let plain = open_to_add(&write_block(&folder.files()), None).expect("opens");
    assert_eq!(doubtful_size(&plain), None);

    write(&document(1, block([60.0, 40.0, 3.0])), &folder.files().join("face.3mf"));
    let _app = App::new(&folder, Outside::default(), quick());
    let mut client = Client::new(&folder, true);
    let opened = client.ok("open_document", json!({"path": "face"}));
    let added = client.edit(&opened["rev"], json!([{"op": "import", "path": "eye.stl", "plate": "p1"}]));
    assert!(added["also_did"].to_string().contains("under 10 mm"), "{added}");
}
