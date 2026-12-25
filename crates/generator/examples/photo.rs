use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use slicer_editor::Origin;
use slicer_generator::{PLAIN, PhotoModels, Trellis};
use slicer_mcp::{Desk, Folders, ModelWish, Options, Outside, Patience, Server, Workspace, default_machines};

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [program, models, photo, project, folder, rest @ ..] = arguments.as_slice() else {
        panic!("PROGRAM MODELS PHOTO PROJECT FOLDER [stop]");
    };
    let folder = PathBuf::from(folder);
    std::fs::create_dir_all(&folder).expect("a folder");
    let trellis = Trellis { program: program.into(), models: models.into() };
    let outside = Outside { generator: Arc::new(PhotoModels::here(trellis, PLAIN, folder.clone())), ..Outside::default() };
    let (_server, inbox) = Server::new(Arc::new(|| {}));
    let options = Options { machines: default_machines(), prices: folder.join("prices.tsv"), folders: Folders::new([folder.clone()]), outside };
    let mut desk = Desk::new(Workspace::new(options).expect("a workspace"), inbox, Patience::default());
    desk.open(PathBuf::from(project));
    while desk.workspace().active().is_none() {
        desk.turn(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
    }
    let tab = desk.workspace().active().expect("a tab");
    let (id, plate, before) = (tab.id.clone(), tab.editor.document().plates[0].id.clone(), tab.editor.document().clone());
    let photo = PathBuf::from(photo);
    let name = photo.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let started = Instant::now();
    desk.make_model(ModelWish { tab: id.clone(), plate, name, longest_side: 80.0, origin: Origin::Person, label: "Photo".to_owned() }, &photo);
    let mut told = String::new();
    let mut stopped = None;
    let mut has_begun = false;
    loop {
        desk.turn(Instant::now());
        let news = desk.workspace().makings().first().map(|making| {
            let look = making.look();
            let shape = look.shape.as_ref().map(|shape| shape.triangles.len());
            let ends = look.shape.as_ref().map(|shape| {
                let of = |axis: usize| shape.vertices.iter().map(move |vertex| vertex[axis]);
                [0, 1, 2].map(|axis| (of(axis).fold(f32::MAX, f32::min), of(axis).fold(f32::MIN, f32::max)))
            });
            (making.id.clone(), look.shape.is_some(), look.failure.clone(), format!("{:?} behind {:?} triangles {shape:?} at {ends:.1?} center {:.1?} failure {:?}", look.stage, look.behind, making.center, look.failure))
        });
        match news {
            Some((making, has_shape, failure, text)) => {
                has_begun = true;
                if text != told {
                    println!("{:6.1} s  {text}", started.elapsed().as_secs_f64());
                    told = text;
                }
                if failure.is_some() {
                    break;
                }
                if has_shape && rest.first().is_some_and(|word| word == "stop") {
                    desk.workspace_mut().stop_making(&making);
                    stopped = Some(Instant::now());
                }
            }
            None if has_begun => break,
            None if started.elapsed() > Duration::from_secs(30) => panic!("it did not start"),
            None => {}
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("{:6.1} s  ended, stopped {stopped:?}", started.elapsed().as_secs_f64());
    let made = desk.workspace_mut().take_made();
    println!("{made:?}");
    let editor = &mut desk.workspace_mut().tab_mut(&id).expect("the tab").editor;
    let after = editor.document().clone();
    for placement in after.plates.iter().flat_map(|plate| &plate.placements) {
        let object = &after.objects[&placement.object];
        println!("{} {} triangles, {} colors, at {:?}", object.name, object.parts[0].mesh.triangles.len(), placement.color_map.len(), &placement.transform.0[9..]);
    }
    if !made.is_empty() {
        desk.save(&id, Some(folder.join("made.3mf")), true);
        while !folder.join("made.3mf").exists() {
            desk.turn(Instant::now());
            std::thread::sleep(Duration::from_millis(20));
        }
        let editor = &mut desk.workspace_mut().tab_mut(&id).expect("the tab").editor;
        editor.undo(Origin::Person).expect("undone");
        println!("one undo gives back the same project: {}", *editor.document() == before);
    }
    std::thread::sleep(Duration::from_secs(1));
}
