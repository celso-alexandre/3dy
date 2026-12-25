use slicer_editor::{Batch, Editor, Origin};
use slicer_model::{ColorId, Profile, ProfileId, ProfileKind, SettingValue, SlotIndex};

use super::*;
use crate::overlap::tests::{block, plate_with};

const BED: f64 = 256.0;

fn with_tower(pieces: Vec<([f64; 2], [f32; 2])>, colors: u8, settings: &[(&str, &str)]) -> Document {
    let mut document = plate_with(pieces.into_iter().map(|(at, [x, y])| (vec![block([x, y, 20.0], [0.0; 3])], at)).collect());
    let usual = [("enable_prime_tower", "1"), ("prime_tower_width", "30"), ("prime_volume", "30"), ("layer_height", "0.2"), ("prime_tower_brim_width", "5")];
    let values = usual.iter().chain(settings).map(|(key, value)| ((*key).to_owned(), SettingValue::One((*value).to_owned())));
    let profile = Profile { kind: ProfileKind::Process, name: "p".into(), source: String::new(), source_version: String::new(), values: values.collect() };
    document.profiles.insert(ProfileId("p".into()), profile);
    let plate = &mut document.plates[0];
    let slot = plate.settings.palette[0].clone();
    plate.settings.palette = vec![slot; usize::from(colors)];
    plate.settings.purge.volumes = vec![vec!["0".into(); usize::from(colors)]; usize::from(colors)];
    plate.placements[0].color_map = (0..colors).map(|color| (ColorId(color + 1), SlotIndex(color))).collect();
    let first = plate.placements[0].object.clone();
    let object = document.objects.get_mut(&first).expect("an object");
    let part = object.parts[0].clone();
    let colored = |color: u8| slicer_model::Part { id: slicer_model::PartId(format!("c{color}")), color: Some(ColorId(color + 1)), ..part.clone() };
    object.parts = (0..colors).map(colored).collect();
    document
}

fn body(document: &Document) -> Body {
    Reader { document, plate: &document.plates[0] }.tower().expect("a tower")
}

fn settle(document: &Document) -> Result<Option<Document>, Problem> {
    let Some(command) = settle_tower(document, &[], &document.plates[0].id)? else { return Ok(None) };
    let mut editor = Editor::new(document.clone());
    editor.set_known_settings(["wipe_tower_x", "wipe_tower_y"].map(str::to_owned).into());
    editor.run(Batch::new(Origin::Person, "tower", vec![command])).expect("valid");
    Ok(Some(editor.document().clone()))
}

fn is_near(found: f64, real: f64) -> bool {
    (-0.1..0.6).contains(&(found - real))
}

#[test]
fn the_size_matches_towers_the_official_app_made() {
    let deep = body(&with_tower(vec![([20.0; 2], [20.0; 2])], 6, &[("layer_height", "0.08")]));
    assert!((deep.core[1] - 76.7).abs() < 2.0 && is_near(deep.over[0], 8.4) && is_near(deep.over[1], 6.5), "{deep:?}");
    let shallow = body(&with_tower(vec![([20.0; 2], [20.0; 2])], 3, &[("layer_height", "0.16")]));
    assert!((shallow.core[1] - 16.1).abs() < 1.0 && is_near(shallow.over[0], 6.8) && is_near(shallow.over[1], 8.0), "{shallow:?}");
}

#[test]
fn a_tower_that_fits_stays_and_one_color_has_none() {
    let place = [("wipe_tower_x", "200"), ("wipe_tower_y", "200")];
    assert_eq!(settle(&with_tower(vec![([20.0; 2], [20.0; 2])], 3, &place)), Ok(None));
    let outside = [("wipe_tower_x", "200"), ("wipe_tower_y", "300")];
    assert_eq!(settle(&with_tower(vec![([20.0; 2], [20.0; 2])], 1, &outside)), Ok(None));
    assert_eq!(settle(&with_tower(vec![([20.0; 2], [20.0; 2])], 3, &[("wipe_tower_x", "200"), ("wipe_tower_y", "300"), ("enable_prime_tower", "0")])), Ok(None));
}

#[test]
fn a_tower_outside_goes_to_the_nearest_free_place_and_pieces_stay() {
    let place = [("wipe_tower_x", "205"), ("wipe_tower_y", "210"), ("layer_height", "0.08")];
    let document = with_tower(vec![([20.0; 2], [20.0; 2])], 6, &place);
    let moved = settle(&document).expect("room").expect("moved");
    let found = body(&moved);
    assert!(found.fits([BED; 2]) && found.at[0] == 205.0 && (165.0..175.0).contains(&found.at[1]), "{found:?}");
    assert_eq!(moved.plates[0].placements, document.plates[0].placements);
    assert_eq!(settle(&moved), Ok(None));
}

#[test]
fn a_moved_tower_keeps_away_from_pieces() {
    let place = [("wipe_tower_x", "205"), ("wipe_tower_y", "210"), ("layer_height", "0.08")];
    let document = with_tower(vec![([190.0, 100.0], [60.0, 150.0])], 6, &place);
    let moved = settle(&document).expect("room").expect("moved");
    let found = body(&moved);
    assert!(found.fits([BED; 2]));
    let is_left = found.at[0] + found.core[0] + found.over[0] <= 189.0;
    let is_before = found.at[1] + found.core[1] + found.over[1] <= 99.0;
    assert!(is_left || is_before, "{found:?}");
}

#[test]
fn a_full_plate_says_there_is_no_place() {
    let place = [("wipe_tower_x", "205"), ("wipe_tower_y", "210"), ("layer_height", "0.08")];
    let document = with_tower(vec![([15.0; 2], [225.0; 2])], 6, &place);
    assert_eq!(settle(&document), Err(Problem::NoPlaceForTower(document.plates[0].id.clone())));
}

#[test]
fn a_tower_on_a_piece_moves_and_one_inside_a_frame_stays() {
    let place = [("wipe_tower_x", "100"), ("wipe_tower_y", "100")];
    let document = with_tower(vec![([90.0; 2], [60.0; 2])], 3, &place);
    let moved = settle(&document).expect("room").expect("moved");
    assert!(!touches_a_piece(&moved, &moved.plates[0], &body(&moved)));
    assert_eq!(moved.plates[0].placements, document.plates[0].placements);
    assert_eq!(settle(&moved), Ok(None));
    let bars = vec![([60.0, 60.0], [120.0, 10.0]), ([60.0, 160.0], [120.0, 10.0]), ([60.0, 60.0], [10.0, 110.0]), ([170.0, 60.0], [10.0, 110.0])];
    assert_eq!(settle(&with_tower(bars, 3, &place)), Ok(None));
}

#[test]
fn a_tower_without_a_place_is_where_the_official_app_puts_it() {
    let own = body(&with_tower(vec![([20.0; 2], [20.0; 2])], 3, &[]));
    assert_eq!(own.at, [15.0, 220.0]);
    let below = with_tower(vec![([4.0, 165.0], [51.0, 76.0])], 3, &[]);
    let moved = settle(&below).expect("room").expect("moved");
    assert!(body(&moved).at != [15.0, 220.0] && !touches_a_piece(&moved, &moved.plates[0], &body(&moved)));
}

#[test]
fn a_slanted_wall_beside_the_tower_is_not_on_it() {
    let square = [[0.0; 2], [10.0; 2]];
    assert!(!covers(square, [[8.0, 14.0], [14.0, 8.0], [11.0, 11.0]]));
    assert!(covers(square, [[4.0, 14.0], [14.0, 4.0], [9.0, 9.0]]));
    assert!(!covers(square, [[8.0, 14.0], [14.0, 8.0], [14.0, 14.0]]));
    assert!(covers(square, [[-50.0, -50.0], [50.0, -50.0], [0.0, 90.0]]));
    assert!(covers(square, [[4.0, 4.0], [5.0, 4.0], [4.0, 5.0]]));
}

#[test]
fn colors_that_never_meet_in_a_layer_need_a_smaller_tower() {
    let place = [("wipe_tower_x", "15"), ("wipe_tower_y", "180"), ("layer_height", "0.08")];
    let mut document = with_tower(vec![([100.0, 20.0], [60.0; 2])], 6, &place);
    let id = document.plates[0].placements[0].object.clone();
    let object = document.objects.get_mut(&id).expect("an object");
    let part = object.parts[0].clone();
    object.parts = (0..6_u8)
        .map(|color| {
            let mut own = part.clone();
            own.id = slicer_model::PartId(format!("c{color}"));
            own.color = Some(ColorId(color + 1));
            own.transform.0[11] = f64::from(color) * 24.0;
            own
        })
        .collect();
    assert_eq!(most_colors_in_a_layer(&document, &document.plates[0]), 1);
    assert_eq!(settle(&document), Ok(None));
    let parts = &mut document.objects.get_mut(&id).expect("an object").parts;
    parts.iter_mut().for_each(|part| part.transform.0[11] = 0.0);
    assert_eq!(most_colors_in_a_layer(&document, &document.plates[0]), 6);
    assert!(settle(&document).expect("room").is_some());
}

#[test]
fn painted_colors_count_only_where_they_are() {
    let mut document = with_tower(vec![([100.0, 20.0], [60.0; 2])], 2, &[]);
    let id = document.plates[0].placements[0].object.clone();
    let object = document.objects.get_mut(&id).expect("an object");
    object.parts.truncate(1);
    let part = &mut object.parts[0];
    let mut paint = slicer_model::PartPaint::default();
    paint.color.set(0, "8");
    part.paint = std::sync::Arc::new(paint);
    assert_eq!(most_colors_in_a_layer(&document, &document.plates[0]), 2);
}
