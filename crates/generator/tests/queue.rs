use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use slicer_engine::{Locks, Room};
use slicer_generator::{Computer, PLAIN, PhotoModels, Trellis};
use slicer_mcp::{Control, Generator, MakingNews, MakingStage};

const PROGRAM: &str = "#!/bin/sh
echo '[1/6] preprocess'
echo '[3/6] sparse-structure flow'
mkdir -p stages
printf blocks > stages/1-blocks.glb
printf 'stage\\tblocks\\t1.0\\t/work/stages/1-blocks.glb\\n'
test -e SECRET && echo '[6/7] a secret is open'
sleep 2
printf model > model.glb
# --stages
";

fn stand_in(folder: &Path) -> Trellis {
    let (program, models) = (folder.join("trellis-cli"), folder.join("models"));
    std::fs::create_dir_all(&models).expect("made");
    let secret = folder.with_extension("secret");
    std::fs::write(&secret, "x").expect("written");
    std::fs::write(&program, PROGRAM.replace("SECRET", &secret.to_string_lossy())).expect("written");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("may run");
    Trellis { program, models }
}

#[test]
fn models_wait_for_each_other_and_slicing_does_not_wait() {
    if let Err(trouble) = Computer::now().best(PLAIN) {
        println!("not tried on this computer now: {trouble:?}");
        return;
    }
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("queue-{}", std::process::id()));
    let trellis = stand_in(&folder);
    let turns = Mutex::new(Vec::new());
    let waited = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for number in 0..2 {
            let own = PhotoModels::here(trellis.clone(), PLAIN, folder.join(number.to_string()));
            let (turns, waited) = (&turns, &waited);
            scope.spawn(move || {
                let mut began = None;
                let mut shapes = 0;
                let mut stages = Vec::new();
                let model = own.make(b"picture", &Control::default(), &mut |news| match news {
                    MakingNews::Waiting { behind } => waited.lock().expect("whole").push(behind),
                    MakingNews::Stage { stage, .. } => {
                        began.get_or_insert_with(Instant::now);
                        stages.push(stage);
                    }
                    MakingNews::Shape(_) => shapes += 1,
                });
                assert_eq!((model.expect("a model"), shapes, stages), (b"model".to_vec(), 1, vec![MakingStage::Looking, MakingStage::Finding]));
                turns.lock().expect("whole").push((began.expect("begun"), Instant::now()));
            });
        }
        std::thread::sleep(Duration::from_millis(1200));
        assert!(Room::now().models.is_some());
        assert!(Locks::of_this_computer().shared != Locks::of_the_graphics_card().shared);
        assert!(!Locks::of_the_graphics_card().are_free());
    });
    let turns = turns.into_inner().expect("whole");
    assert!(turns[1].0 >= turns[0].1 - Duration::from_millis(200), "both at once");
    assert_eq!(waited.into_inner().expect("whole").len(), 1);
    std::fs::remove_file(folder.with_extension("secret")).expect("removed");
    std::fs::remove_dir_all(folder).expect("removed");
}
