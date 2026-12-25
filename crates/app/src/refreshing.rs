use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{Align2, Rect, Ui, pos2, vec2};
use slicer_editor::Revision;
use slicer_mcp::WindowEvent;
use slicer_model::ObjectId;

use crate::app::App;
use crate::text::{fill, text};
use crate::theme::{Icon, medium, semibold};

const MOST: usize = 32;

#[derive(Clone, Debug, PartialEq)]
enum News {
    Taken(Option<ObjectId>, Revision),
    Asks,
    ModelAsks(ObjectId),
}

#[derive(Default)]
pub struct Refreshing {
    news: Vec<(String, String, News)>,
    taking: Option<(String, String, Instant)>,
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

impl Refreshing {
    fn add(&mut self, tab: String, path: PathBuf, news: News) {
        let name = name_of(&path);
        self.news.retain(|(own, known, old)| *own != tab || matches!(news, News::ModelAsks(_)) && !(matches!(old, News::Taken(..)) || *known == name));
        self.news.push((tab, name, news));
        let extra = self.news.len().saturating_sub(MOST);
        self.news.drain(..extra);
    }

    fn drop_model(&mut self, tab: &str, name: &str) {
        self.news.retain(|(own, known, _)| own != tab || known != name);
    }

    pub fn describe(&self) -> String {
        format!("{:?}", self.news.iter().map(|(_, name, news)| format!("{name}:{news:?}")).collect::<Vec<_>>()).replace(' ', "")
    }
}

impl App {
    pub fn file_news(&mut self, event: WindowEvent) {
        if let WindowEvent::ModelChanged { tab, .. } = &event {
            self.refreshing.taking.take_if(|(own, _, _)| own == tab);
        }
        match event {
            WindowEvent::FileTaken { tab, path, revision } => {
                if let Some(own) = self.tabs.iter_mut().find(|own| own.id == tab) {
                    (own.notices_hidden, own.purge_told) = (false, false);
                }
                self.refreshing.add(tab, path, News::Taken(None, revision));
            }
            WindowEvent::FileChanged { tab, path, .. } => self.refreshing.add(tab, path, News::Asks),
            WindowEvent::ModelChanged { tab, path, piece, is_taken: true, report } => {
                let file = self.desk.workspace().tabs().iter().find(|file| file.id == tab);
                let Some(revision) = file.map(|file| file.editor.revision()) else { return };
                self.showing.look_at(tab.clone(), piece.clone());
                match report {
                    Some(report) if report.lost_places > 0 || !report.is_matched => {
                        self.refreshing.drop_model(&tab, &name_of(&path));
                        self.model_came_in(tab, revision, &name_of(&path), &piece, &report);
                    }
                    _ => self.refreshing.add(tab, path, News::Taken(Some(piece), revision)),
                }
            }
            WindowEvent::ModelChanged { tab, path, piece, is_taken: false, .. } => self.refreshing.add(tab, path, News::ModelAsks(piece)),
            _ => {}
        }
    }

    pub fn has_file_news(&self) -> bool {
        let Some(tab) = self.tabs.get(self.active) else { return false };
        self.refreshing.news.iter().any(|(own, _, _)| *own == tab.id)
    }

    pub fn file_news_bar(&mut self, ui: &mut Ui, rect: Rect) {
        const LONGEST: Duration = Duration::from_secs(120);
        let revision = self.editor().revision();
        let id = self.tabs[self.active].id.clone();
        self.refreshing.taking.take_if(|(_, _, since)| since.elapsed() > LONGEST);
        if let Some((_, name, _)) = self.refreshing.taking.as_ref().filter(|(own, _, _)| *own == id) {
            let theme = self.theme;
            let galley = ui.painter().layout_no_wrap(fill("replace.working", &[("name", name)]), medium(13.0), theme.on_bar);
            let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 72.0), galley.size() + vec2(28.0, 18.0));
            ui.painter().rect_filled(bar, 7.0, theme.bar);
            ui.painter().galley(bar.min + vec2(14.0, 9.0), galley, theme.on_bar);
            return;
        }
        let workspace = self.desk.workspace();
        let has_newer = workspace.has_newer(&id);
        self.refreshing.news.retain(|(own, _, news)| *own != id || match news {
            News::Taken(_, taken) => *taken == revision,
            News::Asks => has_newer,
            News::ModelAsks(_) => true,
        });
        let Some((_, name, news)) = self.refreshing.news.iter().find(|(own, _, _)| *own == id).cloned() else { return };
        let (words, buttons): (&str, &[(&'static str, &str)]) = match &news {
            News::Taken(None, _) => ("fresh.taken", &[("undo", "app.undo_short")]),
            News::Taken(Some(_), _) => ("fresh.model_taken", &[("undo", "app.undo_short")]),
            News::Asks => ("fresh.asks", &[("keep", "fresh.keep"), ("see", "fresh.see")]),
            News::ModelAsks(_) => ("fresh.model_asks", &[("keep", "fresh.keep_model"), ("take", "fresh.take_model")]),
        };
        let theme = self.theme;
        let labels: Vec<(&'static str, &str, f32)> = buttons
            .iter()
            .map(|(action, label)| {
                let label = text(label);
                (*action, label, ui.painter().layout_no_wrap(label.to_owned(), semibold(13.0), theme.bar).size().x + 24.0)
            })
            .collect();
        let wide: f32 = labels.iter().map(|(_, _, width)| width + 8.0).sum();
        let galley = ui.painter().layout(fill(words, &[("name", &name)]), medium(13.0), theme.on_bar, (rect.width() - wide - 90.0).max(160.0));
        let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 78.0), vec2(galley.size().x + wide + 62.0, galley.size().y + 26.0));
        self.cover(ui, bar, "file news");
        ui.painter().rect_filled(bar, 7.0, theme.bar);
        ui.painter().galley(pos2(bar.min.x + 16.0, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let mut right = bar.max.x - 40.0;
        let mut chosen = None;
        for (action, label, width) in labels {
            let button = Rect::from_min_max(pos2(right - width, bar.center().y - 14.0), pos2(right, bar.center().y + 14.0));
            right = button.min.x - 8.0;
            let response = self.click(ui, button, format!("news {action}"));
            ui.painter().rect_filled(button, 4.0, theme.on_bar.gamma_multiply(if response.hovered() { 1.0 } else { 0.9 }));
            theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, label, semibold(13.0), theme.bar, width - 6.0);
            if response.clicked() {
                chosen = Some(action);
            }
        }
        let close = pos2(bar.max.x - 20.0, bar.center().y);
        let dismiss = self.click(ui, Rect::from_center_size(close, vec2(24.0, 24.0)), "news close");
        theme.icon(ui.painter(), close, Icon::Close, theme.on_bar);
        if dismiss.clicked() {
            chosen = Some(if news == News::Asks { "keep" } else { "close" });
        }
        let Some(chosen) = chosen else { return };
        self.refreshing.news.retain(|(own, known, old)| *own != id || *known != name || *old != news);
        match (chosen, news) {
            ("undo", _) => self.undo(true),
            ("keep", News::Asks) => self.desk.workspace_mut().keep_mine(&id),
            ("see", _) => {
                self.desk.workspace_mut().show_new_version(&id);
            }
            ("take", News::ModelAsks(piece)) => {
                self.refreshing.taking = Some((id.clone(), name, Instant::now()));
                self.desk.take_newer_model(&id, &piece);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_news_of_a_file_replaces_the_ones_before() {
        let mut fresh = Refreshing::default();
        fresh.add("d1".into(), "/a/one.3mf".into(), News::Asks);
        fresh.add("d2".into(), "/a/two.3mf".into(), News::Asks);
        fresh.add("d1".into(), "/a/one.3mf".into(), News::Taken(None, Revision(4)));
        assert_eq!(fresh.news.len(), 2);
        for model in ["x.stl", "y.stl", "x.stl"] {
            fresh.add("d1".into(), model.into(), News::ModelAsks(ObjectId("o1".into())));
        }
        assert_eq!(fresh.news.iter().filter(|(tab, _, _)| tab == "d1").count(), 2);
    }
}
