use slicer_engine::gcode::{Kind, Share};

use crate::facts::Facts;
use crate::file::{Body, Edit, Face, File};

#[derive(Clone, Copy, Debug)]
pub enum Change {
    Appears,
    Disappears,
    Grows,
    Shrinks,
    Becomes(f64),
    OnlyListed,
    StaysAway,
    Stays,
}

pub struct Row {
    pub name: &'static str,
    pub scene: File,
    pub before: Vec<Edit>,
    pub after: Vec<Edit>,
    pub measure: fn(&Facts) -> f64,
    pub change: Change,
}

const PIECE: [Kind; 5] = [Kind::OuterWall, Kind::InnerWall, Kind::SparseInfill, Kind::SolidInfill, Kind::TopSurface];
const SUPPORT: [Kind; 2] = [Kind::Support, Kind::SupportInterface];
const LAYERS: &str = "Metadata/custom_gcode_per_layer.xml";
const TREE: Edit = Edit::Setting("support_type", "tree(auto)");
const GRID: Edit = Edit::Setting("support_type", "normal(auto)");
const SUPPORTED: Edit = Edit::Setting("enable_support", "1");
const NO_BRIM: Edit = Edit::Setting("brim_type", "no_brim");
const CLASSIC: Edit = Edit::Setting("wall_generator", "classic");
const MIXED: [Edit; 2] = [Edit::Setting("wall_generator", "classic"), Edit::Setting("sparse_infill_pattern", "lockedzag")];

fn cube() -> Body {
    Body::cuboid([-10.0, -10.0, 0.0], [10.0, 10.0, 12.0])
}

fn block() -> File {
    File::one(vec![cube()])
}

fn table() -> File {
    File::one(vec![Body::cuboid([-4.0, -4.0, 0.0], [4.0, 4.0, 10.2]).with(Body::cuboid([-15.0, -15.0, 10.0], [15.0, 15.0, 13.0]))])
}

fn shelf() -> File {
    let post = Body::cuboid([-4.0, -4.0, 1.0], [4.0, 4.0, 12.2]);
    File::one(vec![Body::cuboid([-22.0, -22.0, 0.0], [22.0, 22.0, 3.0]).with(post).with(Body::cuboid([-15.0, -15.0, 12.0], [15.0, 15.0, 15.0]))])
}

fn funnel() -> File {
    let square = |half: f32| [[-half, -half], [half, -half], [half, half], [-half, half]];
    File::one(vec![Body::between(&square(5.0), &square(15.0), 0.0, 10.0)])
}

fn ledge() -> File {
    let outline = |to: f32| [[9.0, -0.4], [to, -0.4], [to, 0.4], [9.0, 0.4]];
    File::one(vec![cube().with(Body::between(&outline(10.0), &outline(12.5), 6.0, 8.0))])
}

fn halves() -> File {
    let half = |from: f32| Body::cuboid([from, -10.0, 0.0], [from + 10.0, 10.0, 12.0]);
    File::one(vec![half(-10.0), half(0.0)])
}

fn face_down() -> File {
    let ring = |low: [f32; 2], high: [f32; 2]| Body::cuboid([low[0], low[1], 0.0], [high[0], high[1], 1.0]);
    let sides = ring([-15.0, -15.0], [15.0, -6.0]).with(ring([-15.0, 6.0], [15.0, 15.0]));
    let base = sides.with(ring([-15.0, -6.0], [-6.0, 6.0])).with(ring([6.0, -6.0], [15.0, 6.0]));
    let base = base.with(Body::cuboid([-15.0, -15.0, 1.0], [15.0, 15.0, 3.0])).set("extruder", "1");
    let inlay = Body::cuboid([-6.0, -6.0, 0.0], [6.0, 6.0, 1.0]).set("extruder", "2");
    let top = Body::cuboid([-10.0, -10.0, 3.0], [10.0, 10.0, 4.0]).set("extruder", "3");
    File::one(vec![base, inlay, top]).colors(3)
}

fn two() -> File {
    let left = Body::cuboid([-10.0, -10.0, 0.0], [0.0, 10.0, 12.0]).set("extruder", "1");
    File::one(vec![left, Body::cuboid([0.0, -10.0, 0.0], [10.0, 10.0, 12.0]).set("extruder", "2")]).colors(2)
}

fn wide() -> File {
    let left = Body::cuboid([-30.0, -30.0, 0.0], [0.0, 30.0, 6.0]).set("extruder", "1");
    File::one(vec![left, Body::cuboid([0.0, -30.0, 0.0], [30.0, 30.0, 6.0]).set("extruder", "2")]).colors(2)
}

fn two_tables() -> File {
    let post = Body::cuboid([-4.0, -4.0, 0.0], [4.0, 4.0, 10.2]).with(Body::cuboid([-25.0, -25.0, 10.0], [25.0, 25.0, 13.0]));
    File::one(vec![post.set("extruder", "1"), Body::cuboid([4.0, -4.0, 0.0], [9.0, 4.0, 10.0]).set("extruder", "2")]).colors(2)
}

fn round() -> File {
    let outline: Vec<[f32; 2]> = (0..180).map(|step| (step as f32).to_radians() * 2.0).map(|angle| [10.0 * angle.cos(), 10.0 * angle.sin()]).collect();
    File::one(vec![Body::prism(&outline, 0.0, 6.0)])
}

fn ring() -> File {
    let wall = |low: [f32; 2], high: [f32; 2]| Body::cuboid([low[0], low[1], 0.0], [high[0], high[1], 6.0]);
    let sides = wall([-15.0, -15.0], [15.0, -7.0]).with(wall([-15.0, 7.0], [15.0, 15.0]));
    File::one(vec![sides.with(wall([-15.0, -8.0], [-7.0, 8.0])).with(wall([7.0, -8.0], [15.0, 8.0]))])
}

fn wedge() -> File {
    File::one(vec![Body::prism(&[[-15.0, -1.5], [15.0, 0.0], [-15.0, 1.5]], 0.0, 4.0)])
}

fn blade() -> File {
    File::one(vec![cube().with(Body::cuboid([9.0, -0.15, 0.0], [20.0, 0.15, 12.0]))])
}

fn painted(color: &'static str, face: Face) -> Edit {
    Edit::Paint("paint_color", face, color)
}

fn at_layer(kind: u8, code: &str) -> Edit {
    let layer = format!("<layer top_z=\"6\" type=\"{kind}\" extruder=\"2\" color=\"#1EB45A\" extra=\"{code}\" gcode=\"{code}\"/>");
    let text = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<custom_gcodes_per_layer>\n<plate>\n<plate_info id=\"1\"/>\n{layer}\n<mode value=\"MultiAsSingle\"/>\n</plate>\n</custom_gcodes_per_layer>\n");
    Edit::Entry(LAYERS, text)
}

fn region(kind: &'static str, low: [f32; 3], high: [f32; 3]) -> Body {
    Body::cuboid(low, high).kind(kind)
}

fn whole(kind: &'static str) -> Body {
    region(kind, [-20.0, -20.0, 0.0], [20.0, 20.0, 11.0])
}

fn features() -> Vec<Row> {
    let row = |name, scene, before: Vec<Edit>, after, measure, change| Row { name, scene, before, after, measure, change };
    let corner = || region("modifier_part", [0.0, -11.0, 0.0], [11.0, 11.0, 13.0]);
    let sharp = || vec![Edit::Setting("fuzzy_skin", "none")];
    vec![
        row("pause", block(), vec![], vec![at_layer(1, "M400 U1")], |facts| facts.sliced.pauses as f64, Change::Appears),
        row("custom code, held until approved", block(), vec![], vec![at_layer(4, "M117 hello")], |facts| facts.times("M117 hello"), Change::StaysAway),
        row("custom code, approved", block(), vec![], vec![at_layer(4, "M117 hello"), Edit::Approve], |facts| facts.times("M117 hello"), Change::Appears),
        row("color change at a layer", block().colors(2), vec![], vec![at_layer(2, "tool_change")], |facts| facts.layers_with(1), Change::Appears),
        row("height range", block(), vec![], vec![Edit::Entry("Metadata/layer_config_ranges.xml", "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<objects>\n <object id=\"1\">\n  <range min_z=\"0\" max_z=\"6\">\n   <option opt_key=\"extruder\">0</option>\n   <option opt_key=\"layer_height\">0.12</option>\n  </range>\n </object>\n</objects>\n".into())], Facts::layers, Change::Grows),
        row("a piece sunk on purpose", block(), vec![], vec![Edit::Sink(2.0)], Facts::layers, Change::Becomes(50.0)),
        row("a piece a hair under the bed", block(), vec![Edit::Sink(0.05)], vec![Edit::Setting("wall_loops", "6")], |facts| facts.length(Kind::InnerWall), Change::Grows),
        row("color paint on a sunk piece", block().colors(2), vec![Edit::Sink(2.0)], vec![painted("8", Face::Front)], |facts| facts.by_tool(1, &PIECE), Change::Appears),
        row("support paint on a sunk piece", table(), vec![Edit::Sink(2.0), SUPPORTED, Edit::Setting("support_type", "tree(manual)")], vec![Edit::Paint("paint_supports", Face::Underside, "4")], |facts| facts.length(Kind::Support), Change::Appears),
        row("height range on a sunk piece", block(), vec![Edit::Sink(2.0)], vec![Edit::Entry("Metadata/layer_config_ranges.xml", "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<objects>\n <object id=\"1\">\n  <range min_z=\"0\" max_z=\"6\">\n   <option opt_key=\"extruder\">0</option>\n   <option opt_key=\"layer_height\">0.12</option>\n  </range>\n </object>\n</objects>\n".into())], Facts::layers, Change::Grows),
        row("pause on a sunk piece", block(), vec![Edit::Sink(2.0)], vec![at_layer(1, "M400 U1")], |facts| facts.height_of("pause"), Change::Becomes(6.0)),
        row("color change on a sunk piece", block().colors(2), vec![Edit::Sink(2.0)], vec![at_layer(2, "tool_change")], |facts| facts.height_of("second color"), Change::Becomes(6.0)),
        row("pause on a piece that is not sunk", block(), vec![], vec![at_layer(1, "M400 U1")], |facts| facts.height_of("pause"), Change::Becomes(6.0)),
        row("color change on a piece that is not sunk", block().colors(2), vec![], vec![at_layer(2, "tool_change")], |facts| facts.height_of("second color"), Change::Becomes(6.0)),
        row("two colors in the first layer, third on top", face_down(), vec![at_layer(4, "M117 hello")], vec![Edit::ClearEntries], Facts::inlay, Change::Stays),
        row("variable layer height", block(), vec![], vec![Edit::Entry("Metadata/layer_heights_profile.txt", "object_id=1|0;0.2;4;0.2;4;0.12;12;0.12\n".into())], Facts::layers, Change::Grows),
        row("variable layer height, sunk piece", block(), vec![Edit::Sink(2.0)], vec![Edit::Entry("Metadata/layer_heights_profile.txt", "object_id=1|0;0.2;4;0.2;4;0.12;10;0.12\n".into())], Facts::layers, Change::Grows),
        row("brim ears", block(), vec![NO_BRIM], vec![Edit::Setting("brim_type", "painted|brim_ears"), Edit::Entry("Metadata/brim_ear_points.txt", "brim_points_format_version=0\nobject_id=1|10 10 -6.0001 6 -10 -10 -6.0001 6\n".into())], |facts| facts.length(Kind::Brim), Change::Appears),
        row("automatic brim ears", block(), vec![NO_BRIM], vec![Edit::Setting("brim_type", "brim_ears|-")], |facts| facts.length(Kind::Brim), Change::Appears),
        row("color paint", block().colors(2), vec![], vec![painted("8", Face::Front)], |facts| facts.by_tool(1, &PIECE), Change::Appears),
        row("support paint, wanted", table(), vec![SUPPORTED, Edit::Setting("support_type", "tree(manual)")], vec![Edit::Paint("paint_supports", Face::Underside, "4")], |facts| facts.length(Kind::Support), Change::Appears),
        row("support paint, blocked", table(), vec![SUPPORTED, TREE], vec![Edit::Paint("paint_supports", Face::Underside, "8")], |facts| facts.length(Kind::Support), Change::Disappears),
        row("seam paint, wanted", block(), vec![Edit::Setting("seam_position", "back")], vec![Edit::Paint("paint_seam", Face::Front, "4")], Facts::seam, Change::Shrinks),
        row("fuzzy paint", block(), sharp(), vec![Edit::Paint("paint_fuzzy_skin", Face::Front, "4")], |facts| facts.count(Kind::OuterWall), Change::Grows),
        row("negative part", block(), vec![], vec![Edit::Add(region("negative_part", [-4.0, -4.0, -1.0], [4.0, 4.0, 13.0]))], |facts| facts.hole(30), Change::Shrinks),
        row("modifier with a setting", block(), vec![], vec![Edit::Add(corner().set("sparse_infill_density", "70%"))], |facts| facts.length(Kind::SparseInfill), Change::Grows),
        row("modifier with a color", block().colors(2), vec![], vec![Edit::Add(corner().set("extruder", "2"))], |facts| facts.by_tool(1, &PIECE), Change::Appears),
        row("support blocker", table(), vec![SUPPORTED, TREE], vec![Edit::Add(whole("support_blocker"))], |facts| facts.length(Kind::Support), Change::Disappears),
        row("support enforcer", table(), vec![SUPPORTED, Edit::Setting("support_type", "tree(manual)")], vec![Edit::Add(whole("support_enforcer"))], |facts| facts.length(Kind::Support), Change::Appears),
        row("setting of an object", block(), vec![], vec![Edit::OnObject("wall_loops", "6")], |facts| facts.length(Kind::InnerWall), Change::Grows),
        row("setting of a part", two(), vec![], vec![Edit::OnPart(1, "sparse_infill_density", "70%")], |facts| facts.length(Kind::SparseInfill), Change::Grows),
        row("setting of a part, one color", halves(), vec![], vec![Edit::OnPart(1, "sparse_infill_density", "70%")], |facts| facts.length(Kind::SparseInfill), Change::Grows),
        row("support only for one object", table(), vec![], vec![Edit::OnObject("enable_support", "1")], |facts| facts.length(Kind::Support), Change::Appears),
        row("piece by piece", block().beside(cube(), 60.0), vec![], vec![Edit::Setting("print_sequence", "by object")], Facts::falls, Change::Appears),
        row("piece by piece, set on the plate", block().beside(cube(), 60.0), vec![], vec![Edit::OnPlate("print_sequence", "by object")], Facts::falls, Change::Appears),
        row("vase mode", block(), vec![], vec![Edit::Setting("spiral_mode", "1")], |facts| facts.length(Kind::SparseInfill), Change::Disappears),
        row("vase mode, set on the plate", block(), vec![], vec![Edit::OnPlate("spiral_mode", "true")], |facts| facts.length(Kind::SparseInfill), Change::Disappears),
        row("plate type", block(), vec![Edit::Setting("curr_bed_type", "Textured PEI Plate"), Edit::Setting("textured_plate_temp", "61"), Edit::Setting("hot_plate_temp", "47")], vec![Edit::Setting("curr_bed_type", "High Temp Plate")], |facts| facts.heats_bed(47.0), Change::Appears),
        row("plate type, set on the plate", block(), vec![Edit::Setting("curr_bed_type", "Textured PEI Plate"), Edit::Setting("textured_plate_temp", "61"), Edit::Setting("hot_plate_temp", "47")], vec![Edit::OnPlate("bed_type", "High Temp Plate")], |facts| facts.heats_bed(47.0), Change::Appears),
        row("purge into infill", wide(), vec![Edit::Setting("sparse_infill_density", "60%"), Edit::Setting("flush_into_infill", "0")], vec![Edit::Setting("flush_into_infill", "1")], |facts| facts.laid(Share::Purge) + facts.laid(Share::Tower), Change::Shrinks),
        row("purge into support", two_tables(), vec![SUPPORTED, GRID, Edit::Setting("support_base_pattern_spacing", "0"), Edit::Setting("flush_into_support", "0")], vec![Edit::Setting("flush_into_support", "1")], |facts| facts.laid(Share::Purge) + facts.laid(Share::Tower), Change::Shrinks),
        row("purge into an object", two().beside(cube(), 45.0), vec![], vec![Edit::Setting("flush_into_objects", "1")], |facts| facts.laid(Share::Purge) + facts.laid(Share::Tower), Change::Shrinks),
        row("purge amount", two(), vec![Edit::Setting("printer_flush_multiplier|flush_multiplier", "1")], vec![Edit::Setting("printer_flush_multiplier|flush_multiplier", "1.6")], |facts| facts.laid(Share::Purge), Change::Grows),
    ]
}

type Before = &'static [Edit];

fn settings() -> Vec<Row> {
    let set = |key, scene: File, before: Before, from: &'static str, to, measure, change| {
        let mut before = before.to_vec();
        if !from.is_empty() {
            before.push(Edit::Setting(key, from));
        }
        Row { name: key, scene, before, after: vec![Edit::Setting(key, to)], measure, change }
    };
    const TREES: Before = &[SUPPORTED, TREE];
    const GRIDS: Before = &[SUPPORTED, GRID];
    const STEEP: Before = &[SUPPORTED, GRID, Edit::Setting("support_threshold_angle", "60")];
    const ON_PIECES: Before = &[SUPPORTED, GRID, Edit::Setting("support_on_build_plate_only", "0")];
    let nothing: fn(&Facts) -> f64 = |_| 0.0;
    vec![
        set("enable_support", table(), &[TREE], "0", "1", |facts| facts.length(Kind::Support), Change::Appears),
        set("brim_type", block(), &[], "no_brim", "outer_only", |facts| facts.length(Kind::Brim), Change::Appears),
        set("brim_width", block(), &[Edit::Setting("brim_type", "outer_only")], "3", "8", |facts| facts.length(Kind::Brim), Change::Grows),
        set("brim_object_gap", block(), &[Edit::Setting("brim_type", "outer_only")], "0", "1", |facts| facts.nearest(0..1, &[Kind::Brim], 10.0), Change::Grows),
        set("support_on_build_plate_only", shelf(), GRIDS, "0", "1", |facts| facts.inside(&SUPPORT, 14.0, 3.0).count() as f64, Change::Disappears),
        set("support_type", table(), &[SUPPORTED], "tree(auto)", "normal(auto)", |facts| facts.mean(Kind::Support), Change::Grows),
        set("support_style", table(), GRIDS, "grid", "snug", |facts| facts.length(Kind::Support), Change::Shrinks),
        set("support_threshold_angle", funnel(), TREES, "20", "60", |facts| facts.length(Kind::Support), Change::Appears),
        set("support_top_z_distance", table(), TREES, "0.2", "0.8", |facts| facts.highest(Kind::SupportInterface, 10.0).max(facts.highest(Kind::Support, 10.0)), Change::Shrinks),
        set("support_bottom_z_distance", shelf(), ON_PIECES, "0.2", "0.8", |facts| f64::from(facts.inside(&SUPPORT, 14.0, 3.0).map(|segment| segment.z).fold(20.0, f32::min)) - 3.0, Change::Grows),
        set("support_object_xy_distance", table(), GRIDS, "0.35", "2", |facts| facts.nearest(15..25, &SUPPORT, 4.0), Change::Grows),
        set("support_object_first_layer_gap", table(), GRIDS, "0.2", "2", |facts| facts.nearest(0..1, &SUPPORT, 4.0), Change::Grows),
        set("support_interface_spacing", table(), TREES, "0.2", "2", |facts| facts.length(Kind::SupportInterface), Change::Shrinks),
        set("support_interface_top_layers", table(), TREES, "2", "5", |facts| facts.length(Kind::SupportInterface), Change::Grows),
        set("support_interface_bottom_layers", shelf(), ON_PIECES, "0", "4", |facts| facts.length(Kind::SupportInterface), Change::Grows),
        set("support_interface_pattern", table(), GRIDS, "rectilinear", "concentric", |facts| facts.mean(Kind::SupportInterface), Change::Grows),
        set("support_base_pattern", table(), GRIDS, "rectilinear", "honeycomb", |facts| facts.length(Kind::Support), Change::Grows),
        set("support_base_pattern_spacing", table(), GRIDS, "2.5", "6", |facts| facts.length(Kind::Support), Change::Shrinks),
        set("support_critical_regions_only", funnel(), &[SUPPORTED, TREE, Edit::Setting("support_threshold_angle", "60")], "0", "1", |facts| facts.length(Kind::Support), Change::Shrinks),
        set("support_remove_small_overhang", ledge(), STEEP, "0", "1", |facts| facts.length(Kind::Support), Change::Disappears),
        set("support_speed", table(), GRIDS, "", "31", |facts| facts.feed("Support"), Change::Becomes(31.0)),
        set("support_filament", two_tables(), GRIDS, "1", "2", |facts| facts.by_tool(1, &[Kind::Support]), Change::Appears),
        set("support_interface_filament", two_tables(), GRIDS, "1", "2", |facts| facts.by_tool(1, &[Kind::SupportInterface]), Change::Appears),
        set("tree_support_brim_width|-", table(), &[SUPPORTED, TREE, Edit::Setting("support_style", "tree_strong"), Edit::Setting("tree_support_auto_brim|-", "0")], "1", "8", |facts| facts.length_in(0, Kind::Support) + facts.length_in(0, Kind::Brim), Change::Grows),
        set("tree_support_auto_brim|-", table(), &[SUPPORTED, TREE, Edit::Setting("support_style", "tree_strong"), Edit::Setting("tree_support_brim_width", "15")], "1", "0", |facts| facts.length_in(0, Kind::Support) + facts.length_in(0, Kind::Brim), Change::Grows),
        set("tree_support_wall_count", table(), TREES, "1", "2", |facts| facts.length(Kind::Support), Change::Grows),
        set("support_ironing|-", table(), TREES, "0", "1", |facts| facts.length(Kind::Ironing) + facts.length(Kind::Other) + facts.length(Kind::SupportInterface), Change::Grows),
        set("-|top_z_overrides_xy_distance", table(), GRIDS, "0", "1", nothing, Change::OnlyListed),
        set("-|avoid_crossing_wall_includes_support", table(), GRIDS, "0", "1", nothing, Change::OnlyListed),
        set("sparse_infill_pattern", block(), &[], "grid", "gyroid", |facts| facts.mean(Kind::SparseInfill), Change::Shrinks),
        set("sparse_infill_density", block(), &[], "15%", "40%", |facts| facts.length(Kind::SparseInfill), Change::Grows),
        set("skeleton_infill_density", block(), &MIXED, "15%", "50%", |facts| facts.length(Kind::SparseInfill), Change::Grows),
        set("skin_infill_density", block(), &MIXED, "15%", "50%", |facts| facts.length(Kind::SparseInfill), Change::Grows),
        set("skeleton_infill_line_width", block(), &MIXED, "0.45", "0.6", |facts| facts.widest(Kind::SparseInfill), Change::Becomes(0.6)),
        set("skin_infill_line_width", block(), &MIXED, "0.45", "0.6", |facts| facts.widest(Kind::SparseInfill), Change::Becomes(0.6)),
        set("infill_wall_overlap", block(), &[], "0%", "45%", |facts| facts.reach(30, Kind::SparseInfill) - 17.5, Change::Grows),
        set("sparse_infill_speed", block(), &[], "", "37", |facts| facts.feed("Sparse infill"), Change::Becomes(37.0)),
        set("wall_generator", wedge(), &[], "classic", "arachne", |facts| facts.widths(&[Kind::OuterWall, Kind::InnerWall]), Change::Grows),
        set("wall_loops", block(), &[], "2", "5", |facts| facts.length(Kind::InnerWall), Change::Grows),
        set("wall_sequence", block(), &[], "inner wall/outer wall", "outer wall/inner wall", Facts::walls_from_outside, Change::Grows),
        set("detect_thin_wall", blade(), &[CLASSIC], "0", "1", |facts| facts.reach(30, Kind::OuterWall), Change::Grows),
        set("seam_position", block(), &[], "random", "back", Facts::seam, Change::Grows),
        set("outer_wall_speed", block(), &[], "", "37", |facts| facts.feed("Outer wall"), Change::Becomes(37.0)),
        set("inner_wall_speed", block(), &[], "", "37", |facts| facts.feed("Inner wall"), Change::Becomes(37.0)),
        set("top_surface_speed", block(), &[], "", "37", |facts| facts.feed("Top surface"), Change::Becomes(37.0)),
        set("internal_solid_infill_speed", block(), &[], "", "37", |facts| facts.feed("Internal solid infill"), Change::Becomes(37.0)),
        set("gap_infill_speed", wedge(), &[CLASSIC], "", "23", |facts| facts.feed("Gap infill"), Change::Becomes(23.0)),
        set("initial_layer_speed", block(), &[], "", "23", |facts| facts.feed("first Outer wall"), Change::Becomes(23.0)),
        set("initial_layer_infill_speed", block(), &[], "", "23", |facts| facts.feed("first Bottom surface"), Change::Becomes(23.0)),
        set("travel_speed", ring(), &[], "", "123", Facts::travel_feed, Change::Becomes(123.0)),
        set("default_acceleration", block(), &[], "", "3210", |facts| facts.accelerates(3210.0), Change::Appears),
        set("outer_wall_acceleration", block(), &[], "", "1230", |facts| facts.accelerates(1230.0), Change::Appears),
        set("travel_acceleration", block(), &[], "", "4320", |facts| facts.accelerates(4320.0), Change::Appears),
        set("layer_height", block(), &[], "0.2", "0.12", Facts::layers, Change::Grows),
        set("initial_layer_print_height", block(), &[], "0.2", "0.28", |facts| facts.sliced.layers.first().map_or(0.0, |layer| f64::from(layer.z)), Change::Becomes(0.28)),
        set("initial_layer_line_width", block(), &[CLASSIC], "0.5", "0.62", |facts| facts.width(0..1, Kind::OuterWall), Change::Becomes(0.62)),
        set("outer_wall_line_width", block(), &[CLASSIC], "0.42", "0.55", |facts| facts.width(5..40, Kind::OuterWall), Change::Becomes(0.55)),
        set("inner_wall_line_width", block(), &[CLASSIC], "0.45", "0.55", |facts| facts.width(5..40, Kind::InnerWall), Change::Becomes(0.55)),
        set("top_surface_line_width", block(), &[], "0.42", "0.55", |facts| facts.width(5..60, Kind::TopSurface), Change::Grows),
        set("top_shell_layers", block(), &[], "3", "9", |facts| facts.length(Kind::SolidInfill), Change::Grows),
        set("bottom_shell_layers", block(), &[], "3", "9", |facts| facts.length(Kind::SolidInfill), Change::Grows),
        set("top_surface_pattern", block(), &[], "monotonicline", "concentric", |facts| facts.square(Kind::TopSurface), Change::Grows),
        set("bottom_surface_pattern", block(), &[], "monotonic", "concentric", |facts| facts.square(Kind::BottomSurface), Change::Grows),
        set("internal_solid_infill_pattern", block(), &[], "monotonic", "concentric", |facts| facts.square(Kind::SolidInfill), Change::Grows),
        set("only_one_wall_top|top_one_wall_type", block(), &[], "0|not apply", "1|all top", |facts| facts.length_in(59, Kind::InnerWall), Change::Disappears),
        set("only_one_wall_first_layer", block(), &[], "0", "1", |facts| facts.length_in(0, Kind::InnerWall), Change::Disappears),
        set("resolution", round(), &[Edit::Setting("enable_arc_fitting", "0")], "0.01", "0.3", |facts| facts.count(Kind::OuterWall), Change::Shrinks),
        set("enable_arc_fitting", round(), &[], "0", "1", Facts::arcs, Change::Appears),
        set("reduce_crossing_wall", ring(), &[], "0", "1", nothing, Change::OnlyListed),
        set("ironing_type", block(), &[], "no ironing", "top", |facts| facts.length(Kind::Ironing), Change::Appears),
        set("ironing_angle|-", block(), &[Edit::Setting("ironing_type", "top")], "90", "45", |facts| facts.square(Kind::Ironing), Change::Shrinks),
        set("-|ironing_direction", block(), &[Edit::Setting("ironing_type", "top")], "90", "45", |facts| facts.square(Kind::Ironing), Change::Grows),
        set("elefant_foot_compensation", block(), &[], "0", "0.4", |facts| facts.reach(0, Kind::OuterWall), Change::Shrinks),
        set("xy_contour_compensation", block(), &[], "0", "0.4", |facts| facts.reach(30, Kind::OuterWall), Change::Grows),
        set("xy_hole_compensation", ring(), &[], "0", "0.4", |facts| facts.hole(15), Change::Grows),
        set("raft_layers", block(), &[], "0", "3", Facts::layers, Change::Grows),
        set("raft_first_layer_expansion", block(), &[Edit::Setting("raft_layers", "3")], "1", "8", |facts| facts.reach(0, Kind::Support).max(facts.reach(0, Kind::SupportInterface)), Change::Grows),
        set("fuzzy_skin", block(), &[], "none", "external", |facts| facts.count(Kind::OuterWall), Change::Grows),
        set("-|top_color_penetration_layers", block().colors(2), &[Edit::Paint("paint_color", Face::Upside, "8")], "1", "6", |facts| facts.layers_with(1), Change::Grows),
        set("enable_prime_tower", two(), &[], "0", "1", |facts| facts.length(Kind::Tower), Change::Appears),
        set("prime_tower_width", two(), &[Edit::Setting("enable_prime_tower", "1")], "25", "45", |facts| facts.reach(10, Kind::Tower), Change::Grows),
        set("prime_tower_brim_width", two(), &[Edit::Setting("enable_prime_tower", "1")], "1", "8", |facts| facts.reach(0, Kind::Tower).max(facts.reach(0, Kind::Brim)), Change::Grows),
        set("wipe_tower_wall_type|prime_tower_rib_wall", two(), &[Edit::Setting("enable_prime_tower", "1")], "rectangle|0", "rib|1", |facts| facts.square(Kind::Tower), Change::Shrinks),
        set("-|prime_tower_infill_gap", two(), &[Edit::Setting("enable_prime_tower", "1")], "100%", "300%", |facts| facts.length(Kind::Tower), Change::Shrinks),
        set("filament_prime_volume", two(), &[Edit::Setting("enable_prime_tower", "1")], "15", "60", |facts| facts.laid(Share::Tower), Change::Grows),
        set("nozzle_temperature", block(), &[], "", "207", |facts| facts.heats_nozzle(207.0), Change::Appears),
        set("nozzle_temperature_initial_layer", block(), &[], "", "209", |facts| facts.heats_nozzle(209.0), Change::Appears),
        set("textured_plate_temp", block(), &[Edit::Setting("curr_bed_type", "Textured PEI Plate")], "", "51", |facts| facts.heats_bed(51.0), Change::Appears),
        set("textured_plate_temp_initial_layer", block(), &[Edit::Setting("curr_bed_type", "Textured PEI Plate")], "", "53", |facts| facts.heats_bed(53.0), Change::Appears),
        set("hot_plate_temp", block(), &[Edit::Setting("curr_bed_type", "High Temp Plate")], "", "51", |facts| facts.heats_bed(51.0), Change::Appears),
        set("hot_plate_temp_initial_layer", block(), &[Edit::Setting("curr_bed_type", "High Temp Plate")], "", "53", |facts| facts.heats_bed(53.0), Change::Appears),
        set("filament_flow_ratio", block(), &[], "0.9", "1.1", |facts| facts.laid(Share::Piece), Change::Grows),
        set("filament_max_volumetric_speed", block(), &[], "20", "2", |facts| facts.feed("Sparse infill"), Change::Shrinks),
        set("filament_cost", block(), &[], "", "77", nothing, Change::OnlyListed),
        set("additional_cooling_fan_speed", block(), &[], "0", "60", nothing, Change::OnlyListed),
    ]
}

pub fn rows() -> Vec<Row> {
    let mut rows = features();
    rows.extend(settings());
    rows
}
