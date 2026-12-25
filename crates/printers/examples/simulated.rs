#[path = "../tests/common/mod.rs"]
mod common;

use std::io::BufRead;
use std::net::Ipv4Addr;
use std::path::Path;
use std::time::Duration;

use common::kobra::{self, OnStart};
use common::mini;
use common::{Local, locked};
use serde_json::json;

const HELP: &str = "late SECONDS | refuse | silent | unclear | normal | cut | mute | speak | phone | finish | empty PLACE | material PLACE NAME | ace | full | room | cloud | direct | stubborn FILE | quit";

fn book(folder: &Path, model: &str, code: Option<&str>) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let entry = json!([{"id": "simulated", "name": format!("Simulated {model}"), "model": model, "address": "127.0.0.1", "code": code, "known": null}]);
    std::fs::write(folder.join("printers.json"), entry.to_string())
}

fn kobra(printer: &kobra::Printer, words: &[&str]) -> bool {
    let place = words.get(1).and_then(|place| place.parse::<usize>().ok()).filter(|place| *place < 4).unwrap_or(0);
    {
        let mut machine = locked(&printer.machine);
        match words[0] {
            "late" => machine.late = Duration::from_secs(place.max(1) as u64),
            "refuse" => machine.on_start = OnStart::AbortSoon,
            "silent" => machine.on_start = OnStart::Silence,
            "unclear" => machine.on_start = OnStart::LoseContact,
            "normal" => (machine.on_start, machine.late) = (OnStart::Print, Duration::ZERO),
            "mute" => machine.is_mute = true,
            "speak" => machine.is_mute = false,
            "empty" => machine.slots[place].0 = 4,
            "material" => machine.slots[place] = (5, String::from(*words.get(2).unwrap_or(&"PETG")).leak(), machine.slots[place].2),
            "ace" => machine.has_ace = !machine.has_ace,
            "full" => machine.upload_code = 19010,
            "room" => machine.upload_code = 200,
            "cloud" => machine.mode = "cloud",
            "direct" => machine.mode = "lan",
            "stubborn" => machine.stubborn = Some(words[1..].join(" ")),
            _ => {}
        }
    }
    match words[0] {
        "cut" | "cloud" => printer.broker.cut(),
        "phone" => printer.print("from the phone.gcode"),
        "finish" => printer.finish(),
        _ => {}
    }
    words[0] != "quit"
}

fn mini(printer: &mini::Printer, words: &[&str]) -> bool {
    {
        let mut machine = locked(&printer.machine);
        match words[0] {
            "late" => machine.late = Duration::from_secs(words.get(1).and_then(|time| time.parse().ok()).unwrap_or(3)),
            "refuse" => machine.refuses_start = true,
            "silent" | "unclear" => machine.ignores_start = true,
            "normal" => (machine.refuses_start, machine.ignores_start, machine.late) = (false, false, Duration::ZERO),
            "mute" => machine.is_mute = true,
            "speak" => machine.is_mute = false,
            "empty" => machine.material = "",
            "material" => machine.material = String::from(*words.get(2).unwrap_or(&"PETG")).leak(),
            "full" => machine.is_full = true,
            "room" => machine.is_full = false,
            "cloud" => machine.features = Some(mini::CLOUD),
            "direct" => machine.features = Some(mini::DEVELOPER),
            "finish" => machine.state = "FINISH",
            "stubborn" => machine.stubborn = Some(words[1..].join(" ")),
            _ => {}
        }
    }
    match words[0] {
        "cut" => printer.broker.cut(),
        "phone" => printer.print("from the phone.gcode.3mf"),
        _ => printer.push_all(),
    }
    words[0] != "quit"
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [kind, folder] = &arguments[..] else { return Err("usage: simulated kobra|mini FOLDER".into()) };
    let sockets = Local { fixed: Some(Ipv4Addr::LOCALHOST), ..Local::default() };
    let obeys: Box<dyn Fn(&[&str]) -> bool> = if kind == "mini" {
        book(Path::new(folder), "A1Mini", Some(mini::CODE))?;
        let printer = mini::Printer::at(mini::SERIAL, sockets);
        Box::new(move |words| mini(&printer, words))
    } else {
        book(Path::new(folder), "KobraX", None)?;
        let printer = kobra::Printer::at(sockets);
        Box::new(move |words| kobra(&printer, words))
    };
    println!("ready\n{HELP}");
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let words: Vec<&str> = line.split_whitespace().collect();
        if !words.is_empty() && !obeys(&words) {
            return Ok(());
        }
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}
