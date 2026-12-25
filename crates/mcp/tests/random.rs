mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::*;
use serde_json::{Value, json};
use slicer_editor::Editor;
use slicer_model::Document;

struct Random {
    state: u64,
    ids: Vec<String>,
}

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((value ^ (value >> 31)) % limit.max(1) as u64) as usize
    }

    fn pick<'a, Item>(&mut self, items: &'a [Item]) -> &'a Item {
        &items[self.below(items.len())]
    }

    fn name(&mut self, letter: &str) -> String {
        match self.below(40) {
            0 => "nothing".into(),
            1 => String::new(),
            2 => "p1".into(),
            3 => format!("{letter}{}", 1 + self.below(90)),
            _ => {
                let fitting: Vec<String> = self.ids.iter().filter(|id| id.starts_with(letter)).cloned().collect();
                if fitting.is_empty() { "none".into() } else { self.pick(&fitting).clone() }
            }
        }
    }

    fn piece(&mut self) -> String {
        let letter = *self.pick(&["o", "o", "s", "u"]);
        self.name(letter)
    }

    fn amount(&mut self) -> Value {
        self.pick(&[json!(-5), json!(0), json!(0.5), json!(1), json!(2), json!(30), json!(1e300), json!(-1e-300)])
            .clone()
    }

    fn operation(&mut self) -> Value {
        let (plate, piece, count) = (self.name("p"), self.piece(), 1 + self.below(12));
        let label = *self.pick(&["A", "", "long \u{7} \u{1F600} text"]);
        match self.below(24) {
            0 => json!({"op": "add_plate", "label": label, "like": plate}),
            1 | 2 => json!({"op": "duplicate_plate", "plate": plate, "label": label, "linked": self.below(4) > 0}),
            3 => json!({"op": "plate", "plate": plate, "label": label, "position": count}),
            4 => {
                json!({"op": "plate", "plate": plate, "machine": self.pick(&["kobra_x", "kobra_x7", "a1_mini", "none"])})
            }
            5 => {
                json!({"op": "plate", "plate": plate, "colors": [{}, {"hex": self.pick(&["#00FF11", "#FF0000", "red", "#é1234"])}]})
            }
            6 => json!({"op": "remove_plate", "plate": plate}),
            7 => {
                json!({"op": "merge_colors", "plate": plate, "into": {(1 + self.below(4)).to_string(): 1 + self.below(4)}})
            }
            8 => json!({"op": "plate", "plate": plate, "remove_unused_colors": true}),
            9 => {
                let value =
                    self.pick(&[json!(3), json!("20%"), json!(true), json!(null), json!([1, 2]), json!("x")]).clone();
                let key = *self.pick(&[
                    "wall_loops",
                    "sparse_infill_density",
                    "enable_support",
                    "outer_wall_speed",
                    "nozzle_temperature",
                    "flush_into_infill",
                    "none",
                ]);
                let on = if self.below(3) == 0 { piece } else { plate };
                json!({"op": "settings", "on": [on], "set": {key: value}})
            }
            10 => json!({"op": "settings", "on": ["all"], "reset": [self.pick(&["wall_loops", "brim_width"])]}),
            11 => json!({"op": "copy_settings", "from": plate, "to": [self.name("p")]}),
            12..=14 => {
                let of = if self.below(2) == 0 { json!([piece]) } else { json!([piece, self.piece()]) };
                json!({"op": "unit", "of": of, "count": count})
            }
            15 => json!({"op": "leave_unit", "piece": piece}),
            16 => json!({"op": "separate", "pieces": [piece]}),
            17 => json!({"op": "shape", "of": [piece], "scale": [1, self.pick(&[0.5, 1.0, 2.0]), 1]}),
            18 => json!({"op": "shape", "of": [piece], "tilt_deg": [self.amount(), 90]}),
            19 => json!({"op": "place", "pieces": [piece], "move_mm": [self.amount(), 3], "turn_deg": self.amount()}),
            20 => json!({"op": "place", "pieces": [piece], "to_plate": plate}),
            21 => json!({"op": "arrange", "plate": plate}),
            22 => json!({"op": "remove", "pieces": [piece]}),
            _ => {
                json!({"op": "add_part", "piece": piece, "kind": "solid", "shape": "box", "size_mm": [5, 5, 5], "color": count})
            }
        }
    }

    fn stroke(&mut self) -> Value {
        let on = if self.below(2) == 0 { json!({"all": true}) } else { json!({"color": 1 + self.below(4)}) };
        json!({"on": on, "do": self.pick(&["color", "erase"]), "color": 1 + self.below(4)})
    }
}

fn collect(value: &Value, ids: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            ids.extend(fields.get("id").and_then(Value::as_str).map(str::to_owned));
            fields.values().for_each(|value| collect(value, ids));
        }
        Value::Array(items) => items.iter().for_each(|value| collect(value, ids)),
        _ => {}
    }
}

fn check_rules(document: &Document) {
    let settled = Editor::new(document.clone());
    assert!(settled.repaired().is_empty());
    assert_eq!(settled.document().units, document.units);
    let mut members = BTreeSet::new();
    for member in document.units.values().flat_map(|unit| &unit.members) {
        assert!(members.insert(&member.object), "a piece is in two units");
    }
    assert!(document.objects.keys().all(|object| members.contains(object)));
    for plate in &document.plates {
        let colors = plate.settings.palette.len();
        for placement in &plate.placements {
            assert!(document.objects.contains_key(&placement.object));
            assert!(placement.color_map.values().all(|slot| usize::from(slot.0) < colors));
            assert!(placement.transform.0.iter().all(|value| value.is_finite()));
        }
        assert!(plate.settings.purge.volumes.iter().flatten().all(|cell| !cell.is_empty()));
    }
}

#[test]
fn random_calls_keep_the_editors_rules() {
    let (mut worked, mut refused) = (0, 0);
    let mut reasons: BTreeMap<String, u32> = BTreeMap::new();
    let seeds = std::env::var("SLICER_SEEDS").ok().and_then(|seeds| seeds.parse().ok()).unwrap_or(12);
    for seed in 0..seeds {
        let (_folder, app, mut claude) = prepared(4);
        let mut revision = claude.ok("open_document", json!({"path": "keychain"}))["rev"].clone();
        let mut random = Random { state: seed, ids: Vec::new() };
        for _ in 0..150 {
            let seen = claude.ok("inspect", json!({"what": ["summary", "pieces"]}));
            random.ids.clear();
            collect(&seen, &mut random.ids);
            let before = app.document();
            let base = if random.below(20) == 0 {
                json!(revision.as_u64().unwrap_or(0).saturating_sub(random.below(9) as u64))
            } else {
                revision.clone()
            };
            let (tool, arguments) = match random.below(20) {
                0 => ("history", json!({"do": random.pick(&["undo", "redo"])})),
                1 => (
                    "history",
                    json!({"do": "restore", "to_rev": revision.as_u64().unwrap_or(0).saturating_sub(random.below(9) as u64)}),
                ),
                2 | 3 => (
                    "paint",
                    json!({"label": "p", "base_rev": base, "piece": random.piece(), "strokes": [random.stroke(), random.stroke()]}),
                ),
                4 => (
                    "inspect",
                    json!({"what": ["summary", "pieces", "settings", "cost", "history", "prices"], "query": random.pick(&["", "brim", "wall loops"])}),
                ),
                5 => ("inspect", json!({"since_rev": random.below(100)})),
                _ => {
                    let operations: Vec<Value> = (0..1 + random.below(4)).map(|_| random.operation()).collect();
                    (
                        "edit",
                        json!({"label": "r", "base_rev": base, "ops": operations, "dry_run": random.below(8) == 0}),
                    )
                }
            };
            let (answer, failed) = claude.call(tool, arguments.clone());
            assert_ne!(answer["error"], "internal_error", "seed {seed}: {tool} {arguments}");
            let after = app.document();
            if failed || tool == "inspect" || arguments["dry_run"] == true {
                assert_eq!(before, after, "seed {seed}: {tool} {arguments}\n{answer}");
            }
            check_rules(&after);
            assert!(claude.last_size < 60_000, "{} bytes for {tool} {arguments}", claude.last_size);
            if failed {
                refused += 1;
                *reasons.entry(answer["error"].to_string()).or_insert(0) += 1;
            } else {
                worked += 1;
            }
            let is_kept = answer["rev"].is_u64() && arguments["dry_run"] != true;
            revision = if is_kept { answer["rev"].clone() } else { revision };
            if tool == "edit" && !failed && arguments["dry_run"] != true && before != after && random.below(4) == 0 {
                let undone = claude.ok("history", json!({"do": "undo"}));
                assert_eq!(app.document(), before, "seed {seed}: undo of {arguments}");
                revision = undone["rev"].clone();
            }
        }
    }
    println!("{worked} worked, {refused} refused: {reasons:?}");
    assert!(worked > 500 && refused > 200, "{worked} worked, {refused} refused");
}
