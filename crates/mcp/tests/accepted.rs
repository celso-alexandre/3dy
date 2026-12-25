mod common;

use std::sync::Arc;

use common::*;
use serde_json::{Value, json};
use slicer_mcp::{Control, FilamentUse, FoundWarning, Outside, Refusal, SliceRequest, SliceResult, Slicing};
use slicer_model::*;

struct Warns;

impl Slicing for Warns {
    fn slice(&self, _: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        let warning = |key: &str, may_be_accepted| FoundWarning { words: format!("about {key}"), key: key.into(), content: "0a1b".into(), may_be_accepted };
        Ok(SliceResult {
            details: Default::default(),
            seconds: 3600,
            filaments: vec![FilamentUse { slot: SlotIndex(0), grams: 10.0, wasted_grams: 0.0 }],
            object_grams: Vec::new(),
            object_rolls: Vec::new(),
            waste_causes: Vec::new(),
            first_color: None,
            safe_to_print: true,
            warnings: vec![warning("unused_color", true), warning("roll_not_listed", false)],
        })
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::Cancelled)
    }
}

fn warnings(claude: &mut Client) -> Value {
    claude.ok("slice", json!({"targets": ["p1"]}))["slices"][0]["warnings"].clone()
}

#[test]
fn claude_sees_accepted_warnings_and_needs_the_persons_yes_to_accept_one() {
    let mut start = document(1, block([60.0, 40.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    let folder = Folder::new();
    write_ours(&start, &folder.files().join("piece.3mf"));
    let app = App::new(&folder, Outside { slicing: Arc::new(Warns), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "piece"}));
    let accept = |name: &str, yes: Option<bool>| {
        let mut operation = json!({"op": "plate", "plate": "p1", "accept_warning": name});
        yes.into_iter().for_each(|yes| operation["person_said_yes"] = json!(yes));
        json!([operation])
    };
    assert_eq!(claude.refused(&opened["rev"], accept("unused_color:0a1b", Some(true)))["error"], "not_found", "nothing sliced yet");
    let told = warnings(&mut claude);
    assert_eq!(told, json!([{"text": "about unused_color", "accept_warning": "unused_color:0a1b"}, "about roll_not_listed"]));
    for yes in [None, Some(false)] {
        assert_eq!(claude.refused(&opened["rev"], accept("unused_color:0a1b", yes))["error"], "needs_yes");
    }
    for name in ["roll_not_listed:0a1b", "unused_color:ffff", "unused_color"] {
        assert_eq!(claude.refused(&opened["rev"], accept(name, Some(true)))["error"], "not_found");
    }
    assert!(app.document().plates[0].accepted.is_empty());
    claude.edit(&opened["rev"], accept("unused_color:0a1b", Some(true)));
    assert_eq!(app.document().plates[0].accepted.len(), 1);
    assert_eq!(warnings(&mut claude), json!([{"text": "about unused_color", "accepted": true}, "about roll_not_listed"]));
}
