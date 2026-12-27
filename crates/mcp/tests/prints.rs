mod common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use slicer_mcp::{Control, FilamentUse, Outside, PrintLog, PrintState, Refusal, SliceRequest, SliceResult, Slicing};
use slicer_model::*;

struct Quick;

impl Slicing for Quick {
    fn slice(&self, _: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        Ok(SliceResult {
            details: Default::default(),
            seconds: 3600,
            filaments: vec![FilamentUse { slot: SlotIndex(0), grams: 100.0, wasted_grams: 5.0 }],
            object_grams: Vec::new(),
            object_rolls: Vec::new(),
            waste_causes: Vec::new(),
            first_color: None,
            safe_to_print: true,
            warnings: Vec::new(),
        })
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::Cancelled)
    }
}

#[test]
fn claude_reads_what_was_printed_and_how_it_ended() {
    let mut start = document(1, block([60.0, 40.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    let folder = Folder::new();
    write_ours(&start, &folder.files().join("piece.3mf"));
    let app = App::new(&folder, Outside { slicing: Arc::new(Quick), ..Outside::default() }, quick());
    let log = PrintLog::new(folder.files().join("state/prints.jsonl"));
    app.with(move |workspace| workspace.keep_prints(log));
    let mut claude = Client::new(&folder, true);
    assert_eq!(claude.ok("inspect", json!({"what": ["prints"]}))["prints"]["matching"], 0);
    claude.ok("open_document", json!({"path": "piece"}));
    claude.ok("slice", json!({"targets": ["p1"]}));
    let pieces = app.with(|workspace| {
        let tab = workspace.active().expect("a tab");
        let (id, plate) = (tab.id.clone(), tab.editor.document().plates[0].clone());
        workspace.note_print("job", &id, &plate.id, "Plate 1", "Kobra X", PrintState::Sending);
        workspace.note_print_state("job", PrintState::Printing, false, None);
        workspace.note_print_state("job", PrintState::Stopped, true, Some(40));
        plate.placements.len()
    });
    let told = claude.ok("inspect", json!({"what": ["prints"], "query": "kobra"}))["prints"].clone();
    let print = &told["newest_first"][0];
    assert_eq!((&print["state"], &print["grams"], &print["purge_grams"], &print["stopped_at_percent"]), (&json!("stopped"), &json!(100.0), &json!(5.0), &json!(40)), "{told}");
    assert_eq!(print["pieces"].as_array().expect("pieces").iter().filter_map(|piece| piece["count"].as_u64()).sum::<u64>(), pieces as u64, "{told}");
    assert!(print["ended"].is_string() && print["cost"].is_null() && told["totals_by_state"]["stopped"]["prints_without_price"] == 1, "{told}");
    assert_eq!(claude.ok("inspect", json!({"what": ["prints"], "days": "2001-01-01..2001-01-31"}))["prints"]["matching"], 0);
    assert_eq!(claude.error("inspect", json!({"what": ["prints"], "days": "tomorrow"}))["where"], "days");
}
