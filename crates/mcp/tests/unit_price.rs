mod common;

use std::sync::Arc;

use common::*;
use serde_json::{Value, json};
use slicer_mcp::{Control, FilamentUse, Outside, Refusal, SliceRequest, SliceResult, Slicing, WasteCause};
use slicer_model::{Document, MachineId, Object, ObjectId, PlacementId, PlateId, SlotIndex};

struct TenEachAndPurge;

impl Slicing for TenEachAndPurge {
    fn slice(&self, request: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        let plate = request.document.plates.iter().find(|plate| plate.id == request.plate).expect("plate");
        let object_grams: Vec<(ObjectId, f64)> = plate.placements.iter().map(|placement| (placement.object.clone(), 10.0)).collect();
        let used = |slot: u8| {
            let wasted_grams = 4.0 - f64::from(slot);
            let own = if slot == 0 { object_grams.len() as f64 * 10.0 } else { 0.0 };
            FilamentUse { slot: SlotIndex(slot), grams: own + wasted_grams, wasted_grams }
        };
        Ok(SliceResult {
            details: Default::default(),
            seconds: 3600,
            filaments: (0..4).map(used).collect(),
            object_grams, object_rolls: Vec::new(), waste_causes: Vec::new(),
            first_color: None,
            safe_to_print: true,
            warnings: Vec::new(),
        })
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::Cancelled)
    }
}

fn units_of(claude: &mut Client) -> Vec<Value> {
    claude.ok("inspect", json!({"what": ["cost"]}))["cost"]["units"].as_array().expect("units").clone()
}

fn opened(start: &Document, folder: &Folder) -> (App, Client) {
    write_ours(start, &folder.files().join("kit.3mf"));
    let app = App::new(folder, Outside { slicing: Arc::new(TenEachAndPurge), ..Outside::default() }, quick());
    let mut claude = Client::new(folder, true);
    let opened = claude.ok("open_document", json!({"path": "kit"}));
    claude.edit(&opened["rev"], json!([{"op": "price", "material": "PLA", "per_kg": 100}]));
    (app, claude)
}

#[test]
fn a_unit_costs_all_its_copies_on_every_plate_divided_by_how_many() {
    let folder = Folder::new();
    let mut start = document(4, block([30.0, 30.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    let first = start.plates[0].placements[0].clone();
    let copy = |name: &str, x: f64| {
        let mut copy = first.clone();
        copy.id = PlacementId(name.into());
        copy.transform.0[9] = x;
        copy
    };
    start.objects.remove(&ObjectId("lid".into()));
    let mut second = start.plates[0].clone();
    (second.id, second.label) = (PlateId("other".into()), "Other".into());
    second.placements = vec![copy("d", 20.0)];
    start.plates[0].placements = vec![first.clone(), copy("b", 80.0), copy("c", 140.0)];
    start.plates.push(second);
    let (app, mut claude) = opened(&start, &folder);

    claude.ok("slice", json!({"targets": ["p1"]}));
    let [partial] = &units_of(&mut claude)[..] else { panic!("one unit") };
    assert_eq!((partial.get("cost_each"), &partial["slice_first"]), (None, &json!(["p2"])), "{partial}");
    claude.ok("slice", json!({"targets": ["p2"]}));
    let [whole] = &units_of(&mut claude)[..] else { panic!("one unit") };
    assert_eq!((&whole["units_made"], &whole["grams_each"], &whole["cost_each"]), (&json!(4), &json!(15.0), &json!(1.5)), "{whole}");
    assert_eq!((&whole["purge_cost_fixed"], &whole["purge_cost_each"]), (&json!(2.0), &json!(0.5)));

    let window = app.with(|workspace| {
        let tab = workspace.active().expect("a tab").id.clone();
        workspace.unit_costs(&tab)
    });
    assert_eq!((window[0].cents_each(), window[0].units, window[0].plates.len()), (Some(150), 4, 2));
}

#[test]
fn the_unit_with_the_colors_pays_the_purge_and_the_plain_one_does_not() {
    let folder = Folder::new();
    let mut start = document(4, block([30.0, 30.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    let (_app, mut claude) = opened(&start, &folder);
    claude.ok("slice", json!({}));
    let units = units_of(&mut claude);
    let costs: Vec<_> = units.iter().map(|unit| (unit["cost_each"].as_f64(), unit["purge_cost_each"].as_f64())).collect();
    assert_eq!(costs, [(Some(2.0), Some(1.0)), (Some(1.0), None)], "{units:?}");
}

struct Weighed {
    filaments: Vec<(u8, f64)>,
    objects: Vec<(&'static str, f64)>,
}

impl Slicing for Weighed {
    fn slice(&self, _: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        Ok(SliceResult {
            details: Default::default(),
            seconds: 3600,
            filaments: self.filaments.iter().map(|(slot, grams)| FilamentUse { slot: SlotIndex(*slot), grams: *grams, wasted_grams: 0.0 }).collect(),
            object_grams: self.objects.iter().map(|(object, grams)| (ObjectId((*object).into()), *grams)).collect(), object_rolls: Vec::new(), waste_causes: Vec::new(),
            first_color: None,
            safe_to_print: true,
            warnings: Vec::new(),
        })
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::Cancelled)
    }
}

fn weighed(start: &Document, slices: &[&str], print: Weighed) -> Vec<Value> {
    let folder = Folder::new();
    write_ours(start, &folder.files().join("kit.3mf"));
    let _app = App::new(&folder, Outside { slicing: Arc::new(print), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "kit"}));
    let priced = claude.edit(&opened["rev"], json!([{"op": "price", "material": "PLA", "per_kg": 100}]));
    claude.edit(&priced["rev"], json!([{"op": "price", "plate": "p1", "color": 2, "per_kg": 300}]));
    for plate in slices {
        claude.ok("slice", json!({"targets": [plate]}));
    }
    units_of(&mut claude)
}

#[test]
fn each_unit_pays_for_the_rolls_it_is_printed_with() {
    let mut start = document(4, block([30.0, 30.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    let print = Weighed { filaments: vec![(0, 14.0), (1, 16.0)], objects: vec![("keychain", 20.0), ("lid", 10.0)] };
    let units = weighed(&start, &["p1"], print);
    let costs: Vec<_> = units.iter().map(|unit| (unit["cost_each"].as_f64(), unit["grams_each"].as_f64())).collect();
    assert_eq!(costs, [(Some(5.2), Some(20.0)), (Some(1.0), Some(10.0))], "{units:?}");
}

#[test]
fn a_plate_where_the_piece_is_not_printed_does_not_hide_its_price() {
    let mut start = document(4, block([30.0, 30.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    let mut second = start.plates[0].clone();
    (second.id, second.label) = (PlateId("other".into()), "Other".into());
    second.placements.truncate(1);
    second.placements[0].id = PlacementId("z".into());
    second.placements[0].printable = false;
    start.plates.push(second);
    let print = Weighed { filaments: vec![(0, 30.0)], objects: vec![("keychain", 20.0), ("lid", 10.0)] };
    let units = weighed(&start, &["p1"], print);
    assert_eq!(units.iter().map(|unit| unit["cost_each"].as_f64()).collect::<Vec<_>>(), [Some(2.0), Some(1.0)], "{units:?}");
}

#[test]
fn filling_beside_another_piece_weighs_only_the_unit_that_was_asked_for() {
    let folder = Folder::new();
    let mut start = document(4, block([30.0, 30.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    let (_app, mut claude) = opened(&start, &folder);
    let filled = claude.ok("fill_plate", json!({"piece": "o1", "units": 1, "grams_each": 25}));
    assert_eq!((&filled["count"], &filled["sliced"]["grams_each"]), (&json!(1), &json!(20.0)), "{filled}");
}

#[test]
fn purge_goes_by_layer_to_the_unit_that_needs_the_change_and_only_a_guess_is_called_one() {
    struct TwoPainted(bool);
    impl Slicing for TwoPainted {
        fn slice(&self, _: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
            let slot = SlotIndex;
            let id = |name: &str| ObjectId(name.into());
            let used = |own: &[(&str, &[u8])]| own.iter().map(|(name, slots)| (id(name), slots.iter().copied().map(SlotIndex).collect())).collect();
            let cause = |from, to, grams, own: &[(&str, &[u8])]| WasteCause { from: Some(slot(from)), to: slot(to), grams, used: used(own) };
            let causes = vec![
                cause(0, 1, 6.0, &[("keychain", &[0, 1]), ("lid", &[0])]),
                cause(0, 1, 2.0, &[("keychain", &[0, 1]), ("lid", &[0, 1])]),
                cause(1, 0, 4.0, &[("lid", &[0, 1])]),
            ];
            let rolls = vec![(id("keychain"), slot(0), 15.0), (id("keychain"), slot(1), 5.0), (id("lid"), slot(0), 1.0), (id("lid"), slot(1), 9.0)];
            Ok(SliceResult {
                details: Default::default(),
                seconds: 3600,
                filaments: vec![FilamentUse { slot: slot(0), grams: 20.0, wasted_grams: 4.0 }, FilamentUse { slot: slot(1), grams: 22.0, wasted_grams: 8.0 }],
                object_grams: vec![(id("keychain"), 20.0), (id("lid"), 10.0)],
                object_rolls: if self.0 { rolls } else { Vec::new() },
                waste_causes: if self.0 { causes } else { Vec::new() },
                first_color: None,
                safe_to_print: true,
                warnings: Vec::new(),
            })
        }

        fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
            Err(Refusal::Cancelled)
        }
    }
    let mut start = document(2, block([30.0, 30.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    let keychain = start.objects[&ObjectId("keychain".into())].clone();
    start.objects.insert(ObjectId("lid".into()), Object { id: ObjectId("lid".into()), name: "lid".into(), ..keychain });
    start.plates[0].placements[1].color_map = start.plates[0].placements[0].color_map.clone();
    for (is_known, wanted) in [(true, [(2.7, 0.7), (1.5, 0.5)]), (false, [(2.6, 0.6), (1.6, 0.6)])] {
        let folder = Folder::new();
        write_ours(&start, &folder.files().join("kit.3mf"));
        let _app = App::new(&folder, Outside { slicing: Arc::new(TwoPainted(is_known)), ..Outside::default() }, quick());
        let mut claude = Client::new(&folder, true);
        let opened = claude.ok("open_document", json!({"path": "kit"}));
        claude.edit(&opened["rev"], json!([{"op": "price", "material": "PLA", "per_kg": 100}]));
        claude.ok("slice", json!({}));
        let units = units_of(&mut claude);
        let costs: Vec<_> = units.iter().map(|unit| (unit["cost_each"].as_f64().expect("a price"), unit["purge_cost_each"].as_f64().expect("purge"))).collect();
        assert_eq!(costs, wanted, "{units:?}");
        assert!(units.iter().all(|unit| unit.get("cost_is_an_estimate").is_some() != is_known), "{units:?}");
    }
}

#[test]
fn a_roll_of_an_unnamed_material_costs_what_the_window_shows() {
    let folder = Folder::new();
    let mut start = document(4, block([30.0, 30.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    for slot in &mut start.plates[0].settings.palette {
        slot.filament.changes.insert("filament_type".into(), slicer_model::SettingValue::Many(vec![String::new()]));
    }
    let (_app, mut claude) = opened(&start, &folder);
    claude.ok("slice", json!({}));
    let units = units_of(&mut claude);
    assert!(units.iter().all(|unit| unit["cost_each"].as_f64().is_some()), "{units:?}");
}
