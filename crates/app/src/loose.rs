use eframe::egui::{self, Align2, Color32, Pos2, Rect, Ui, pos2, vec2};
use slicer_editor::{Revision, unit_report};
use slicer_model::{ObjectId, PlateId, UnitId};

use crate::app::App;
use crate::edits;
use crate::text::{count, fill, text};
use crate::theme::{inset, medium, semibold};
use crate::workbench::Popup;

const WIDTH: f32 = 470.0;
const LINE: f32 = 70.0;

#[derive(Clone)]
pub struct Loose {
    pub unit: UnitId,
    pub plate: PlateId,
    pub fits: Vec<(ObjectId, u32)>,
}

#[derive(Clone, PartialEq)]
pub struct Known {
    key: (String, PlateId, UnitId, Revision),
    pub pieces: u32,
    pub can_complete: bool,
}

impl App {
    pub fn offer_loose(&mut self, object: &ObjectId) {
        let (tab, plate) = self.place();
        let revision = self.editor().plate_revision(&plate);
        let asked = (tab.clone(), plate.clone(), revision);
        if self.ui.loose_asked.contains(&asked) {
            return;
        }
        let document = self.document().clone();
        let Some(unit) = document.units.values().find(|unit| unit.members.len() > 1 && unit.members.iter().any(|member| member.object == *object)).map(|unit| unit.id.clone()) else {
            self.ui.notice.get_or_insert_with(|| text("plate.nothing_fits").to_owned());
            return;
        };
        let machines = self.machines.clone();
        let (own_unit, own_plate) = (unit.clone(), plate.clone());
        let work = move || slicer_layout::loose_that_fit(&document, &machines, &own_unit, &own_plate).unwrap_or_default();
        self.later(work, move |app, fits| {
            let fits: Vec<(ObjectId, u32)> = fits.unwrap_or_default().into_iter().filter(|(_, count)| *count > 0).collect();
            let is_same = !app.tabs.is_empty() && app.place() == (asked.0.clone(), asked.1.clone()) && app.editor().plate_revision(&asked.1) == asked.2;
            if is_same && fits.is_empty() {
                app.ui.notice.get_or_insert_with(|| text("plate.nothing_fits").to_owned());
            } else if is_same && app.ui.popup.is_none() {
                app.ui.loose_asked.push(asked);
                app.ui.notice = None;
                app.show_popup(Popup::Loose(Box::new(Loose { unit, plate, fits })));
            }
        });
    }

    pub fn loose_popup(&mut self, ctx: &egui::Context, screen: Rect, loose: &Loose) -> bool {
        let tab = &self.tabs[self.active];
        let objects = tab.objects();
        let rows: Vec<(ObjectId, u32, Option<(usize, usize)>, Option<String>)> = loose
            .fits
            .iter()
            .map(|(object, count)| {
                let place = objects.iter().find(|(_, _, known)| known == object).map(|(plate, item, _)| (*plate, *item));
                (object.clone(), *count, place, tab.piece_name(self.document(), object))
            })
            .collect();
        let size = vec2(WIDTH, 62.0 + rows.len() as f32 * LINE);
        let mut chosen = None;
        let theme = self.theme;
        self.popup_frame(ctx, screen, screen.center() - size / 2.0, size, |app, ui, rect| {
            theme.text(ui.painter(), rect.min + vec2(20.0, 18.0), Align2::LEFT_TOP, text("loose.title"), semibold(15.5), theme.text, WIDTH - 40.0);
            for (at, (object, fits, place, name)) in rows.iter().enumerate() {
                let row = Rect::from_min_size(rect.min + vec2(20.0, 52.0 + at as f32 * LINE), vec2(WIDTH - 40.0, LINE - 8.0));
                let picture = Rect::from_min_size(row.min, vec2(76.0, row.height()));
                let scale = ui.ctx().pixels_per_point();
                if let Some((plate, item)) = place {
                    let texture = app.piece_picture(*plate, *item, at, [(picture.width() * scale) as u32, (picture.height() * scale) as u32]);
                    ui.painter().image(texture, picture, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
                }
                theme.text(ui.painter(), pos2(picture.max.x + 14.0, row.center().y), Align2::LEFT_CENTER, &count("loose.fits", *fits as usize), semibold(14.5), theme.text, 150.0);
                let label = name.as_ref().map_or_else(|| text("loose.put").to_owned(), |name| fill("loose.put_named", &[("name", name)]));
                let button = Rect::from_min_max(pos2(row.max.x - 178.0, row.center().y - 18.0), pos2(row.max.x, row.center().y + 18.0));
                if app.button(ui, button, &format!("loose {}", at + 1), &label, false) {
                    chosen = Some((object.clone(), *fits));
                }
            }
        });
        let Some(wanted) = chosen else { return true };
        let id = self.tabs[self.active].id.clone();
        match self.desk.workspace().loose_commands(&id, &loose.unit, &loose.plate, &[wanted]) {
            Ok(commands) => {
                self.run(text("step.loose"), commands, None);
            }
            Err(_) => self.ui.notice = Some(text("alert.changed").to_owned()),
        }
        false
    }

    pub fn loose_here(&mut self, unit: &UnitId, object: &ObjectId) -> Option<Known> {
        let (tab, plate) = self.place();
        let key = (tab, plate.clone(), unit.clone(), self.editor().revision());
        if self.ui.loose_known.as_ref().is_none_or(|known| known.key != key) {
            let report = unit_report(self.document()).into_iter().find(|report| report.unit == *unit);
            let pieces = report.iter().flat_map(|report| &report.members).flat_map(|member| &member.plates).filter(|own| own.plate == plate).map(|own| own.loose).sum();
            let units = edits::count_on_plate(self.document(), object, &plate);
            let can_complete = pieces > 0 && edits::set_units_on_plate(self.editor(), object, &plate, units + 1).1 > units;
            self.ui.loose_known = Some(Known { key, pieces, can_complete });
        }
        self.ui.loose_known.clone().filter(|known| known.pieces > 0)
    }

    pub fn loose_row(&mut self, ui: &mut Ui, rect: Rect, known: &Known, unit: &UnitId) -> bool {
        let own = self.unit_costs().into_iter().find(|cost| cost.unit == *unit).filter(|cost| cost.gap.is_none());
        let cost = own.map(|cost| crate::unit_price::loose_of(&cost).1).filter(|cost| *cost > 0).map(crate::unit_price::money);
        let loose = count("loose.count", known.pieces as usize);
        let words = if known.can_complete { loose.trim_start_matches(['+', ' ']).to_owned() } else { [Some(loose), cost].into_iter().flatten().collect::<Vec<_>>().join(", ") };
        let room = if known.can_complete { rect.width() - 104.0 } else { rect.width() - 24.0 };
        self.theme.text(ui.painter(), pos2(rect.min.x + 12.0, rect.center().y), Align2::LEFT_CENTER, &words, medium(12.5), self.theme.text, room);
        let button = inset(Rect::from_min_size(pos2(rect.max.x - 94.0, rect.min.y), vec2(94.0, rect.height())), 6.0, 4.0);
        known.can_complete && self.button(ui, button, "complete unit", text("unit.complete"), false)
    }
}
