mod common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};
use slicer_mcp::{Outside, Patience};

const REPEATS: usize = 40;

struct Timed {
    name: String,
    times: Vec<Duration>,
    bytes: usize,
    budget: Duration,
}

struct Clock {
    timed: Vec<Timed>,
}

impl Clock {
    fn call(&mut self, name: &str, claude: &mut Client, tool: &str, arguments: Value) -> Value {
        let started = Instant::now();
        let (answer, failed) = claude.call(tool, arguments);
        let time = started.elapsed();
        assert!(!failed || answer["error"] == "does_not_fit", "{name}: {answer}");
        let budget = Duration::from_millis(50);
        let position = self.timed.iter().position(|timed| timed.name == name).unwrap_or_else(|| {
            self.timed.push(Timed { name: name.to_owned(), times: Vec::new(), bytes: 0, budget });
            self.timed.len() - 1
        });
        self.timed[position].times.push(time);
        self.timed[position].bytes = self.timed[position].bytes.max(claude.last_size);
        answer
    }

    fn report(mut self) {
        println!("{:24} {:>9} {:>9} {:>9} {:>8} {:>8}", "call", "median", "95%", "slowest", "bytes", "~tokens");
        let mut slow = Vec::new();
        for timed in &mut self.timed {
            timed.times.sort();
            let at = |share: usize| timed.times[(timed.times.len() * share).div_ceil(100).max(1) - 1];
            let shown = |time: Duration| format!("{:.1} ms", time.as_secs_f64() * 1000.0);
            let (median, most, slowest) = (shown(at(50)), shown(at(95)), shown(at(100)));
            let tokens = timed.bytes.div_ceil(3);
            println!("{:24} {median:>9} {most:>9} {slowest:>9} {:>8} {tokens:>8}", timed.name, timed.bytes);
            if at(95) > timed.budget {
                slow.push(timed.name.clone());
            }
        }
        assert!(slow.is_empty(), "over budget: {slow:?}");
    }
}

fn measure(source: Option<PathBuf>) {
    let folder = Folder::new();
    let path = folder.files().join("large.3mf");
    match source {
        Some(source) => drop(std::fs::copy(source, &path).expect("copied")),
        None => write(&document(4, sheet(1000)), &path),
    }
    let app = App::new(&folder, Outside::default(), Patience::default());
    let mut claude = Client::new(&folder, true);
    let started = Instant::now();
    let opened = claude.ok("open_document", json!({"path": "large", "machine": "kobra_x7"}));
    println!("open: {:.2} s, {} bytes", started.elapsed().as_secs_f64(), claude.last_size);
    let triangles: usize =
        app.document().objects.values().flat_map(|object| &object.parts).map(|part| part.mesh.triangles.len()).sum();
    println!("triangles: {triangles}");
    let mut clock = Clock { timed: Vec::new() };
    let mut revision = opened["rev"].clone();
    for round in 0..REPEATS {
        let started = Instant::now();
        let mut fresh = Client::new(&folder, round % 2 == 0);
        fresh.ok("inspect", json!({"what": ["printers"]}));
        let time = started.elapsed();
        if round == 0 {
            let budget = Duration::from_millis(200);
            clock.timed.push(Timed { name: "connection".into(), times: Vec::new(), bytes: fresh.last_size, budget });
        }
        let connection = clock.timed.iter_mut().find(|timed| timed.name == "connection").expect("measured");
        connection.times.push(time);
    }
    for round in 0..REPEATS {
        for (name, arguments) in [
            ("summary", json!({})),
            ("pieces", json!({"what": ["pieces"]})),
            ("one setting", json!({"what": ["settings"], "query": "brim width"})),
            ("changed settings", json!({"what": ["settings"]})),
            ("cost", json!({"what": ["cost"]})),
        ] {
            clock.call(name, &mut claude, "inspect", arguments);
        }
        let size = 40 + round;
        let team = json!([
            {"op": "duplicate_plate", "plate": "p1", "as": "a", "label": "A"},
            {"op": "plate", "plate": "a", "colors": [{"hex": "#112233"}]},
            {"op": "duplicate_plate", "plate": "p1", "as": "b", "label": "B"},
            {"op": "plate", "plate": "b", "colors": [{"hex": "#332211"}]},
        ]);
        for (name, operations) in [
            ("label", json!([{"op": "plate", "plate": "p1", "label": format!("round {round}")}])),
            ("setting", json!([{"op": "settings", "on": ["p1"], "set": {"wall_loops": round + 3}}])),
            ("size of a piece", json!([{"op": "shape", "of": ["o1"], "size_mm": {"axis": "longest", "mm": size}}])),
            ("tilt of a piece", json!([{"op": "shape", "of": ["o1"], "tilt_deg": [10, 5]}])),
            ("two plates and colors", team),
            (
                "one more unit",
                json!([{"op": "unit", "of": ["o1"], "count": opened["units"][0]["count"].as_u64().unwrap_or(1) + 1}]),
            ),
        ] {
            let request = json!({"label": name, "base_rev": revision, "ops": operations});
            let edited = clock.call(name, &mut claude, "edit", request);
            revision = edited["rev"].clone();
            if edited["error"].is_null() && name != "label" && name != "setting" {
                revision = clock.call("undo", &mut claude, "history", json!({"do": "undo"}))["rev"].clone();
            }
        }
    }
    for round in 0..REPEATS {
        let stroke = json!([{"on": {"color": 1 + round % 2}, "do": "color", "color": 2 - round % 2}]);
        if opened["plates"][0]["colors"].as_array().is_some_and(|colors| colors.len() > 1) {
            let request = json!({"label": "paint", "base_rev": revision, "piece": "o1", "strokes": stroke});
            let painted = clock.call("recolor a painted piece", &mut claude, "paint", request);
            revision = painted["rev"].clone();
            if revision.as_u64() > Some(1) && round % 2 == 1 {
                claude.call("history", json!({"do": "undo"}));
                revision = claude.ok("inspect", json!({}))["rev"].clone();
            }
        }
    }
    clock.report();
}

#[test]
#[ignore = "run alone, in release mode, on a quiet machine"]
fn two_million_triangles_within_the_budgets() {
    measure(None);
}

#[test]
#[ignore = "needs SLICER_SPEED_FILE, in release mode, on a quiet machine"]
fn a_real_file_within_the_budgets() {
    measure(Some(std::env::var_os("SLICER_SPEED_FILE").expect("SLICER_SPEED_FILE").into()));
}
