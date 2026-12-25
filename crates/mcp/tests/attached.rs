mod common;

use common::*;
use slicer_mcp::*;
use slicer_model::*;
use slicer_package::Package;

const HEIGHTS: &str = "Metadata/layer_heights_profile.txt";
const EARS: &str = "Metadata/brim_ear_points.txt";
const RANGES: &str = "Metadata/layer_config_ranges.xml";

fn twins() -> Document {
    let mut document = document(1, block([30.0, 20.0, 10.0]));
    let first = document.objects[&ObjectId("lid".into())].clone();
    let second = Object { id: ObjectId("twin".into()), ..first.clone() };
    document.objects = [(first.id.clone(), first), (second.id.clone(), second)].into();
    let placements = &mut document.plates[0].placements;
    placements[0].object = ObjectId("lid".into());
    placements[1].object = ObjectId("twin".into());
    document
}

fn opened(attached: &[(&str, &str)]) -> Opened {
    let folder = Folder::new();
    let path = folder.files().join("twins.3mf");
    write(&twins(), &path);
    let mut package = Package::read(&path).expect("read");
    attached.iter().for_each(|(entry, text)| package.set(entry, text.as_bytes().to_vec()));
    package.write(&path).expect("written");
    open_project(&path).expect("opens")
}

#[test]
fn equal_pieces_are_linked_only_when_what_the_file_attaches_is_equal_too() {
    assert_eq!(opened(&[]).linked, 1);
    let range = |id: u32, height: &str| format!("<object id=\"{id}\"><range min_z=\"0\" max_z=\"5\"><option opt_key=\"layer_height\">{height}</option></range></object>");
    let ranges = |inside: String| format!("<?xml version=\"1.0\"?>\n<objects>{inside}</objects>");
    let cases = [
        (HEIGHTS, "object_id=2|0;0.1;10;0.1\n".to_owned(), 0),
        (HEIGHTS, "object_id=1|0;0.1;10;0.1\nobject_id=2|0;0.1;10;0.1\n".to_owned(), 1),
        (HEIGHTS, "object_id=1|0;0.1;10;0.1\nobject_id=2|0;0.3;10;0.3\n".to_owned(), 0),
        (EARS, "object_id=1|1 1 0 5\n".to_owned(), 0),
        (RANGES, ranges(range(2, "0.1")), 0),
        (RANGES, ranges(range(1, "0.1") + &range(2, "0.1")), 1),
        (RANGES, ranges(range(1, "0.1") + &range(2, "0.3")), 0),
    ];
    for (entry, text, linked) in cases {
        assert_eq!(opened(&[(entry, &text)]).linked, linked, "{text}");
    }
}

#[test]
fn claude_hears_that_a_cut_or_an_import_leaves_height_ranges_behind() {
    let ranges = "<objects><object id=\"1\"><range min_z=\"0\" max_z=\"5\"><option opt_key=\"layer_height\">0.1</option></range></object></objects>";
    for (attached, is_told) in [(Some(ranges), true), (None, false)] {
        let folder = Folder::new();
        for name in ["own", "other"] {
            let path = folder.files().join(format!("{name}.3mf"));
            let mut start = document(1, block([30.0, 20.0, 10.0]));
            start.plates[0].machine = Some(MachineId("kobra_x".into()));
            write_ours(&start, &path);
            let mut package = Package::read(&path).expect("read");
            attached.into_iter().for_each(|text| package.set(RANGES, text.as_bytes().to_vec()));
            package.write(&path).expect("written");
        }
        let _app = App::new(&folder, Outside::default(), quick());
        let mut claude = Client::new(&folder, true);
        let opened = claude.ok("open_document", serde_json::json!({"path": "own"}));
        let cut = claude.edit(&opened["rev"], serde_json::json!([{"op": "cut", "piece": "o1", "axis": "z", "at_mm": 5}]));
        let added = claude.edit(&cut["rev"], serde_json::json!([{"op": "import", "path": "other.3mf", "plate": "new"}]));
        for answer in [cut, added] {
            assert_eq!(answer["also_did"].to_string().contains("height ranges"), is_told, "{answer}");
        }
    }
}

#[test]
fn linking_keeps_heights_and_ears_of_the_right_piece_in_the_saved_file() {
    let folder = Folder::new();
    let (path, again) = (folder.files().join("three.3mf"), folder.files().join("again.3mf"));
    let mut start = twins();
    let mut third = start.plates[0].placements[0].clone();
    (third.id, third.object) = (PlacementId("c".into()), ObjectId("keychain".into()));
    third.transform.0[9] += 120.0;
    start.objects.insert(third.object.clone(), Object { parts: document(1, block([9.0, 9.0, 9.0])).objects[&third.object].parts.clone(), id: third.object.clone(), ..start.objects[&ObjectId("lid".into())].clone() });
    start.plates[0].placements.push(third);
    write(&start, &path);
    let mut package = Package::read(&path).expect("read");
    package.set(HEIGHTS, b"object_id=1|0;0.1;10;0.1\nobject_id=2|0;0.1;10;0.1\n".to_vec());
    package.set(EARS, b"object_id=3|4 4 0 5\n".to_vec());
    package.write(&path).expect("written");
    let opened = open_project(&path).expect("opens");
    let document = opened.editor.document();
    assert_eq!((opened.linked, document.objects.len()), (1, 2));
    let project = |compatibility: &_| slicer_project::write(document, compatibility, &opened.carried);
    slicer_threemf::save(document, opened.source.as_ref(), &project, &again).expect("saved");
    let reopened = open_project(&again).expect("opens");
    let source = reopened.source.expect("a file");
    let attached: Vec<(usize, Vec<Vec<u8>>)> = reopened.editor.document().objects.values().map(|object| {
        let copies = reopened.editor.document().plates[0].placements.iter().filter(|placement| placement.object == object.id).count();
        (copies, source.attachments(object))
    }).collect();
    assert_eq!(attached.len(), 2);
    assert!(attached.contains(&(2, vec![b"0;0.1;10;0.1".to_vec()])) && attached.contains(&(1, vec![b"4 4 0 5".to_vec()])), "{attached:?}");
}

#[test]
fn copies_saved_as_separate_pieces_are_units_of_their_own_and_not_one_kit() {
    let folder = Folder::new();
    let path = folder.files().join("copies.3mf");
    let mut start = twins();
    let lid = start.objects[&ObjectId("lid".into())].clone();
    let other = Object { id: ObjectId("other".into()), parts: document(1, block([9.0, 9.0, 9.0])).objects[&ObjectId("keychain".into())].parts.clone(), ..lid.clone() };
    let third = Object { id: ObjectId("third".into()), ..lid };
    let model = start.plates[0].placements[0].clone();
    let placed = |object: &ObjectId, x: f64| {
        let mut placement = model.clone();
        (placement.id, placement.object) = (PlacementId(format!("on {}", object.0)), object.clone());
        placement.transform.0[9] = x;
        placement
    };
    let added = [placed(&third.id, 150.0), placed(&other.id, 200.0)];
    start.plates[0].placements.extend(added);
    let mut kit = start.plates[0].clone();
    (kit.id, kit.label) = (PlateId("kit".into()), "Kit".into());
    let mut foot = other.clone();
    foot.id = ObjectId("foot".into());
    foot.parts = document(1, block([5.0, 4.0, 3.0])).objects[&ObjectId("keychain".into())].parts.clone();
    let mut lamp = foot.clone();
    lamp.id = ObjectId("lamp".into());
    lamp.parts = document(1, block([15.0, 14.0, 3.0])).objects[&ObjectId("keychain".into())].parts.clone();
    kit.placements = vec![placed(&foot.id, 30.0), placed(&lamp.id, 90.0)];
    start.plates.push(kit);
    for object in [third, other, foot, lamp] {
        start.objects.insert(object.id.clone(), object);
    }
    write(&start, &path);
    let opened = open_project(&path).expect("opens");
    assert_eq!(opened.linked, 2);
    let mut units: Vec<(u32, usize)> = opened.editor.document().units.values().map(|unit| (unit.count, unit.members.len())).collect();
    units.sort_unstable();
    assert_eq!(units, [(1, 1), (1, 2), (3, 1)]);
}
