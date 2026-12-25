#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Pan,
    Orbit,
    Zoom,
    Edit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Held {
    pub space: bool,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Over {
    Anything,
    Empty,
}

#[derive(Clone, Copy, Debug)]
pub struct Binding {
    pub button: Button,
    pub held: Held,
    pub over: Over,
    pub action: Action,
}

const NONE: Held = Held { space: false, shift: false, control: false, alt: false };
const SPACE: Held = Held { space: true, ..NONE };
const SHIFT: Held = Held { shift: true, ..NONE };
const ALT: Held = Held { alt: true, ..NONE };

pub fn default_bindings(space_drag: Action) -> Vec<Binding> {
    let other = if space_drag == Action::Pan { Action::Orbit } else { Action::Pan };
    let bind = |button, held, over, action| Binding { button, held, over, action };
    vec![
        bind(Button::Left, SPACE, Over::Anything, space_drag),
        bind(Button::Left, Held { shift: true, ..SPACE }, Over::Anything, other),
        bind(Button::Left, Held { control: true, ..SPACE }, Over::Anything, Action::Zoom),
        bind(Button::Right, SPACE, Over::Anything, other),
        bind(Button::Left, ALT, Over::Anything, Action::Orbit),
        bind(Button::Left, NONE, Over::Empty, Action::Orbit),
        bind(Button::Left, NONE, Over::Anything, Action::Edit),
        bind(Button::Middle, NONE, Over::Anything, Action::Pan),
        bind(Button::Middle, SHIFT, Over::Anything, Action::Orbit),
        bind(Button::Right, NONE, Over::Anything, Action::Pan),
    ]
}

#[derive(Default)]
pub struct Navigation {
    pub bindings: Vec<Binding>,
    pub space: bool,
    drag: Option<(Button, Action)>,
}

impl Navigation {
    pub fn new(space_drag: Action) -> Self {
        Navigation { bindings: default_bindings(space_drag), ..Default::default() }
    }

    pub fn space_key(&mut self, pressed: bool, text_focused: bool, pointer_in_view: bool) -> bool {
        if !pressed {
            return std::mem::take(&mut self.space);
        }
        if self.space {
            return true;
        }
        self.space = !text_focused && pointer_in_view;
        self.space
    }

    pub fn focus_lost(&mut self) {
        self.space = false;
        self.drag = None;
    }

    pub fn press(&mut self, button: Button, mut held: Held, over_piece: bool) -> Option<Action> {
        if self.drag.is_some() {
            return None;
        }
        held.space = self.space;
        let action = self
            .bindings
            .iter()
            .find(|b| b.button == button && b.held == held && (b.over == Over::Anything || !over_piece))?
            .action;
        self.drag = Some((button, action));
        Some(action)
    }

    pub fn release(&mut self, button: Button) -> Option<Action> {
        let (held, action) = self.drag?;
        (held == button).then(|| {
            self.drag = None;
            action
        })
    }

    pub fn active(&self) -> Option<Action> {
        self.drag.map(|(_, action)| action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_drag_over_a_piece_pans_and_never_edits() {
        let mut navigation = Navigation::new(Action::Pan);
        assert!(navigation.space_key(true, false, true));
        assert_eq!(navigation.press(Button::Left, Held::default(), true), Some(Action::Pan));
    }

    #[test]
    fn space_types_when_a_text_field_has_focus() {
        let mut navigation = Navigation::new(Action::Pan);
        assert!(!navigation.space_key(true, true, true));
        assert_eq!(navigation.press(Button::Left, Held::default(), true), Some(Action::Edit));
    }

    #[test]
    fn space_outside_the_view_goes_to_the_widgets() {
        assert!(!Navigation::new(Action::Pan).space_key(true, false, false));
    }

    #[test]
    fn key_repeat_and_early_release_do_not_break_the_drag() {
        let mut navigation = Navigation::new(Action::Pan);
        navigation.space_key(true, false, true);
        navigation.press(Button::Left, Held::default(), true);
        assert!(navigation.space_key(true, false, true));
        assert!(navigation.space_key(false, false, true));
        assert_eq!(navigation.active(), Some(Action::Pan));
        assert_eq!(navigation.release(Button::Left), Some(Action::Pan));
        assert_eq!(navigation.press(Button::Left, Held::default(), true), Some(Action::Edit));
    }

    #[test]
    fn space_during_an_edit_does_not_change_it() {
        let mut navigation = Navigation::new(Action::Pan);
        navigation.press(Button::Left, Held::default(), true);
        navigation.space_key(true, false, true);
        assert_eq!(navigation.press(Button::Right, Held::default(), true), None);
        assert_eq!(navigation.active(), Some(Action::Edit));
    }

    #[test]
    fn losing_window_focus_releases_everything() {
        let mut navigation = Navigation::new(Action::Pan);
        navigation.space_key(true, false, true);
        navigation.press(Button::Left, Held::default(), false);
        navigation.focus_lost();
        assert!(!navigation.space && navigation.active().is_none());
    }

    #[test]
    fn space_can_be_rebound_to_orbit() {
        let mut navigation = Navigation::new(Action::Orbit);
        navigation.space_key(true, false, true);
        assert_eq!(navigation.press(Button::Left, Held::default(), true), Some(Action::Orbit));
        navigation.release(Button::Left);
        assert_eq!(navigation.press(Button::Left, Held { shift: true, ..Held::default() }, true), Some(Action::Pan));
    }
}
