use std::io::{BufRead, Read};
use std::sync::mpsc::{Receiver, sync_channel};

use eframe::egui;

use crate::app::App;
use crate::{color, edits};

const LONGEST_LINE: usize = 8192;
const MOST_WAITING: usize = 64;

pub const IS_AVAILABLE: bool = cfg!(feature = "commands");

fn next_line(input: &mut impl BufRead) -> Option<String> {
    let mut line = Vec::new();
    input.by_ref().take(LONGEST_LINE as u64).read_until(b'\n', &mut line).ok()?;
    if line.last() != Some(&b'\n') {
        return None;
    }
    line.pop();
    line.pop_if(|last| *last == b'\r');
    String::from_utf8(line).ok()
}

pub fn listen(ctx: egui::Context) -> Receiver<String> {
    let (sender, receiver) = sync_channel(MOST_WAITING);
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        while let Some(line) = next_line(&mut input) {
            if sender.send(line).is_err() {
                return;
            }
            ctx.request_repaint();
        }
        eprintln!("no more commands are read");
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endless_input_is_not_kept() {
        let mut input = std::io::BufReader::new(b"state\r\nshot a b\n".chain(std::io::repeat(0)));
        assert_eq!(next_line(&mut input).as_deref(), Some("state"));
        assert_eq!(next_line(&mut input).as_deref(), Some("shot a b"));
        assert_eq!(next_line(&mut input), None);
        assert_eq!(next_line(&mut std::io::empty()), None);
    }
}

impl App {
    pub fn remote_command(&mut self, line: &str, ctx: &egui::Context) {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "controls" => {
                for (name, rect, cursor) in self.ui.controls() {
                    println!("control {name}|{:.0}|{:.0}|{cursor:?}", rect.center().x, rect.center().y);
                }
                println!("controls end");
            }
            "state" => println!("state {}", self.describe()),
            "open" => self.open(rest.into(), ctx),
            "save-as" => self.save_tab(self.active, Some(rest.into()), true),
            "shot" => {
                let path = rest.to_owned();
                ctx.request_screenshot(move |image| {
                    let mut out = format!("P6 {} {} 255\n", image.size[0], image.size[1]).into_bytes();
                    out.extend(image.pixels.iter().flat_map(|pixel| [pixel.r(), pixel.g(), pixel.b()]));
                    println!("shot {}", std::fs::write(&path, out).is_ok());
                });
            }
            "drop" => {
                let mut words = rest.splitn(3, ' ');
                let [x, y] = [words.next(), words.next()].map(|word| word.and_then(|word| word.parse().ok()).unwrap_or(0.0));
                self.take_files(words.next().map(Into::into).into_iter().collect(), Some(egui::pos2(x, y)), ctx);
            }
            "drop-here" => self.dropping.arrive(vec![rest.into()], ctx),
            "tidy" => self.tidy(),
            "claude" => self.pretend_claude(rest),
            "replace-project" => {
                let (tab, plate) = self.place();
                let (one, path) = rest.split_once(' ').unwrap_or(("", rest));
                self.replace_project_from(tab, (one == "plate").then_some(plate), path.into());
            }
            "check-pieces" => {
                let (tab, _) = self.place();
                self.desk.workspace_mut().check_pieces(&tab);
                self.open_check();
            }
            "store" => self.open_store(rest),
            "web-show" => self.show_web(rest.parse().unwrap_or(0)),
            "web-close" => self.close_web(rest.parse().unwrap_or(0)),
            "web-brings" => self.web_brings(if rest.starts_with('/') { format!("file\t{rest}") } else { format!("link\t{rest}") }),
            "slice" => self.slice_plates(),
            "measure" if self.painting.is_some() => println!("measure {}", self.measure_painting()),
            "measure" => println!("measure {}", self.measure_frames()),
            "minimize" => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
            "restore" => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false)),
            "popup" => self.ask_to_quit(),
            "close" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            "quit" => std::process::exit(0),
            _ => println!("unknown command"),
        }
    }

    fn pretend_claude(&mut self, rest: &str) {
        let (kind, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let (tab, plate) = self.place();
        let base = slicer_mcp::Happening { tab, plate: Some(plate), ..Default::default() };
        let numbers: Vec<f64> = rest.split(' ').filter_map(|word| word.parse().ok()).collect();
        let piece = self.tabs[self.active].view().items.first().cloned();
        self.showing.happened(match (kind, numbers.as_slice(), piece) {
            ("spot", [x, y, z, from @ ..], Some(piece)) => {
                let from = <[f64; 3]>::try_from(from).ok();
                slicer_mcp::Happening { pieces: vec![piece.clone()], spot: Some(slicer_mcp::Spot { piece, point: [*x, *y, *z], from }), ..base }
            }
            ("layer", [layer, ..], _) => slicer_mcp::Happening { layer: Some(*layer as u32), ..base },
            ("color", [slot, ..], _) => slicer_mcp::Happening { color: Some(slicer_model::SlotIndex(*slot as u8)), ..base },
            _ => slicer_mcp::Happening { settings: vec![rest.to_owned()], ..base },
        });
    }

    fn describe(&self) -> String {
        let general = format!(
            "mode={:?}/{:?} {} makings={} direct={} links={}/{:?} showing={:?} replacing={} news={} tabs={} active={} opening={} popup={} cursor={:?} notice={:?} shaping={:?} {}",
            self.navigation.mode,
            self.navigation.shown(false),
            self.describe_web(),
            self.describe_makings(),
            self.describe_direct(),
            self.arriving.describe(),
            self.links_switch(),
            self.showing.describe(),
            self.replacing.describe(),
            self.refreshing.describe(),
            self.tabs.len(),
            self.active + 1,
            self.opening,
            self.ui.popup_name(),
            self.ui.cursor(),
            self.ui.notice,
            self.shaping.as_ref().map(crate::shaping::Shaping::describe),
            self.describe_adding(),
        );
        let Some(tab) = self.tabs.get(self.active) else { return general };
        let (view, document) = (tab.view(), self.document());
        let mut colors: Vec<&str> = view.used.iter().map(|slot| color::name(view.rolls[*slot].color)).collect();
        colors.sort_unstable();
        let height = tab.item().and_then(|item| view.item_bounds(item)).map_or(0.0, |bounds| bounds.max.z - bounds.min.z);
        let paint: u32 = view.pieces.iter().flat_map(|piece| (0..piece.shape.colors.0.len() as u32).map(|region| piece.slot(region))).fold(7, |hash, slot| {
            hash.wrapping_mul(31).wrapping_add(slot.map_or(99, |slot| slot as u32))
        });
        format!(
            "{general} painting={:?} slicing={:?} sliced={} checking={} issues={} full={} filling={} denser={} live={} ahead={} layer={:?} claude={} report={} changes={} file={:?} changed={} saving={} plate={}/{} label={:?} machine={:?} items={} height={height:.2} colors={colors:?} paint={paint} quality={:?} steps={} units={:?} notices={} hover={:?} yaw={:.1}",
            self.painting.as_ref().map(crate::painting::Painting::describe),
            self.shown_progress().map(|shown| (shown.title, shown.detail)),
            self.result_of(tab.plate).map_or(0, |result| result.seconds),
            self.work.is_checking,
            self.issue_count(),
            document.units.values().any(|unit| unit.full.is_some()),
            self.filling,
            self.describe_denser(),
            self.describe_live(),
            self.ahead.describe(),
            self.work.layers.as_ref().map(|layers| (layers.at, layers.paths.as_ref().map(|paths| paths.count()))),
            self.presence.describe(),
            self.ui.report.as_ref().map_or(0, |report| report.lines.len()),
            crate::settings::changed_count(document, tab.plate),
            crate::files::file_name(self.file()),
            self.file().is_unsaved(),
            self.is_saving(self.active),
            tab.plate + 1,
            tab.plates.len(),
            tab.label(tab.plate),
            view.machine,
            view.items.len(),
            self.target().and_then(|target| edits::step_of(document, tab.plate, &target.printer)),
            self.editor().undo_steps().count(),
            tab.item().and_then(|item| view.object_of(item)).map(|object| (edits::count_on_plate(document, object, &view.id), edits::members(document, object).len())),
            self.file().notices.len(),
            self.hover.as_ref().map(|hover| (hover.piece, hover.regions.len())),
            tab.camera.yaw.to_degrees(),
        )
    }
}
