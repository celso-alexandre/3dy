use serde_json::Value;
use slicer_editor::Item;
use slicer_model::{PlacementId, PlateId};

use crate::answer::Answer;
use crate::text::{fail, say};
use crate::workspace::Workspace;

const MOST_PIECES: usize = 200;
const AFTER_TAKING_OVER: &str = "the person pressed stop and took over. Stop, do not repeat this or try another way. Tell the person what is done and what is not, and ask in the chat. Only after they ask you to go on: tabs {do: resume, person_said_yes: true}. inspect, view and find_files still work";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaudeCall {
    pub id: u64,
    pub claude: u32,
    pub tool: String,
    pub label: Option<String>,
    pub words: String,
    pub tab: Option<String>,
    pub plate: Option<PlateId>,
    pub pieces: Vec<PlacementId>,
    pub is_change: bool,
    pub moves_view: bool,
    pub is_running: bool,
    pub stage: String,
    pub share: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaudeNow {
    pub is_connected: bool,
    pub calls: Vec<ClaudeCall>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Deed {
    pub claude: u32,
    pub tool: String,
    pub tab: Option<String>,
    pub file: Option<String>,
    pub is_done: bool,
}

impl Workspace {
    pub(crate) fn give_back(&mut self) {
        if std::mem::replace(&mut self.is_taken_over, false) {
            self.tell(crate::workspace::WindowEvent::TakenOver { is_taken_over: false });
        }
    }
}

fn asked<'a>(arguments: &'a Value, field: &str) -> Option<&'a str> {
    arguments.get(field).and_then(Value::as_str)
}

pub(crate) fn only_looks(tool: &str, arguments: &Value) -> bool {
    match tool {
        "inspect" | "view" | "find_files" | "job" => true,
        "tabs" => matches!(asked(arguments, "do"), None | Some("list")),
        _ => false,
    }
}

pub(crate) fn may_run_after_taking_over(tool: &str, arguments: &Value) -> bool {
    only_looks(tool, arguments) || tool == "tabs" && asked(arguments, "do") == Some("resume")
}

pub(crate) fn took_over() -> Answer {
    fail!("person_took_over").with("next", AFTER_TAKING_OVER)
}

fn words(tool: &str, arguments: &Value) -> String {
    let given = asked(arguments, "label").map(crate::tools::inspect::short).filter(|label| !label.trim().is_empty());
    given.unwrap_or_else(|| match (tool, asked(arguments, "do")) {
        ("open_document", _) => say!("doing.open"),
        ("tabs", Some("show")) => say!("doing.show"),
        ("tabs", Some("close")) => say!("doing.close"),
        ("tabs", Some("reload")) => say!("doing.reload"),
        ("view", _) => say!("doing.view"),
        ("paint", _) => say!("doing.paint"),
        ("fill_plate", _) => say!("doing.fill"),
        ("slice", _) => say!("doing.slice"),
        ("history", Some("undo")) => say!("doing.undo"),
        ("history", _) => say!("doing.restore"),
        ("save_document", _) => say!("doing.save"),
        ("export", _) => say!("doing.export"),
        ("print", _) => say!("doing.print"),
        ("edit", _) => say!("doing.edit"),
        ("inspect" | "find_files" | "tabs", _) => say!("doing.look"),
        _ => say!("doing.work"),
    })
}

fn named<'a>(arguments: &'a Value, found: &mut Vec<&'a str>) {
    const PLACES: [&str; 7] = ["of", "on", "piece", "pieces", "plate", "part", "targets"];
    let fields = arguments.as_object().into_iter().flatten();
    for (name, value) in fields {
        match value {
            Value::String(text) if PLACES.contains(&name.as_str()) => found.push(text),
            Value::Array(items) if PLACES.contains(&name.as_str()) => found.extend(items.iter().filter_map(Value::as_str)),
            Value::Array(items) if name == "ops" => items.iter().for_each(|item| named(item, found)),
            _ => {}
        }
    }
}

pub(crate) fn described(workspace: &Workspace, claude: u32, id: u64, tool: &str, arguments: &Value) -> ClaudeCall {
    let tab = asked(arguments, "doc").or_else(|| workspace.active().map(|tab| tab.id.as_str()));
    let tab = tab.filter(|_| !matches!(tool, "open_document" | "find_files")).and_then(|id| workspace.tabs().iter().find(|tab| tab.id == id));
    let mut names = Vec::new();
    named(arguments, &mut names);
    let (mut plates, mut pieces) = (Vec::new(), Vec::new());
    for item in tab.into_iter().flat_map(|tab| names.iter().filter_map(|name| tab.aliases.item(name))) {
        let document = tab.map(|tab| tab.editor.document());
        if let Item::Plate(plate) = item {
            plates.push(plate);
            continue;
        }
        for plate in document.into_iter().flat_map(|document| &document.plates) {
            let own = plate.placements.iter().filter(|placement| match item {
                Item::Piece(piece) => placement.id == *piece,
                Item::Object(object) | Item::Part(object, _) => placement.object == *object,
                _ => false,
            });
            let before = pieces.len();
            pieces.extend(own.map(|placement| placement.id.clone()));
            if pieces.len() > before {
                plates.push(&plate.id);
            }
        }
    }
    pieces.truncate(MOST_PIECES);
    let is_one_plate = plates.first().is_some_and(|first| plates.iter().all(|plate| plate == first));
    let does = asked(arguments, "do");
    ClaudeCall {
        id,
        claude,
        tool: tool.to_owned(),
        label: asked(arguments, "label").map(crate::tools::inspect::short),
        words: words(tool, arguments),
        tab: tab.map(|tab| tab.id.clone()),
        plate: plates.first().filter(|_| is_one_plate).map(|plate| (*plate).clone()),
        pieces,
        is_change: !only_looks(tool, arguments) && tool != "slice" && does != Some("show"),
        moves_view: tool == "open_document" || tool == "tabs" && does == Some("show") || tool == "view" && arguments["point_out"] == true,
        ..ClaudeCall::default()
    }
}

pub(crate) fn deed(call: &ClaudeCall, file: Option<String>, arguments: &Value, answer: &Answer) -> Option<Deed> {
    let is_told = match call.tool.as_str() {
        "open_document" | "save_document" | "slice" | "export" | "print" => true,
        "tabs" => matches!(asked(arguments, "do"), Some("close" | "reload")),
        _ => false,
    };
    let opened = || answer.data["doc"].as_str().map(str::to_owned);
    let own_file = || answer.data["file"].as_str().map(str::to_owned);
    is_told.then(|| Deed {
        claude: call.claude,
        tool: call.tool.clone(),
        tab: call.tab.clone().or_else(opened),
        file: file.or_else(own_file),
        is_done: !answer.failed,
    })
}
