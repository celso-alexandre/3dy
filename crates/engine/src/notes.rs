#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    Floating,
    Overhang,
    OnlyFromPlate,
    TooClose,
    KeepOut,
    TooTall,
    EmptyLayer,
    Timelapse,
    Clogging,
    WrongPlate,
    Tower,
    Shrinkage,
    Unknown,
}

const KNOWN: [(&str, Note); 20] = [
    ("floating regions", Note::Floating),
    ("floating cantilever", Note::Floating),
    ("support on build plate only", Note::OnlyFromPlate),
    ("large overhangs", Note::Overhang),
    ("unsupported overhangs", Note::Overhang),
    ("exclusion area", Note::KeepOut),
    ("clumping detection", Note::KeepOut),
    ("too close to others", Note::TooClose),
    ("too tall", Note::TooTall),
    ("empty first layer", Note::EmptyLayer),
    ("empty layer", Note::EmptyLayer),
    ("timelapse", Note::Timelapse),
    ("time-lapse", Note::Timelapse),
    ("clog", Note::Clogging),
    ("softening", Note::Clogging),
    ("not suggested to be used to print filament", Note::WrongPlate),
    ("does not support to print", Note::WrongPlate),
    ("prime tower", Note::Tower),
    ("shrinkage", Note::Shrinkage),
    ("wipe tower", Note::Tower),
];

impl Note {
    pub fn of(text: &str) -> Self {
        let text = text.to_lowercase();
        KNOWN.iter().find(|(words, _)| text.contains(words)).map_or(Self::Unknown, |(_, note)| *note)
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Floating => "note_floating",
            Self::Overhang => "note_overhang",
            Self::OnlyFromPlate => "note_only_from_plate",
            Self::TooClose => "note_too_close",
            Self::KeepOut => "note_keep_out",
            Self::TooTall => "note_too_tall",
            Self::EmptyLayer => "note_empty_layer",
            Self::Timelapse => "note_timelapse",
            Self::Clogging => "note_clogging",
            Self::WrongPlate => "note_wrong_plate",
            Self::Tower => "note_tower",
            Self::Shrinkage => "note_shrinkage",
            Self::Unknown => "note_unknown",
        }
    }
}

pub fn named_piece(text: &str) -> Option<&str> {
    let rest = text.split_once("It seems object ")?.1;
    Some(rest.split_once(" has ")?.0.trim()).filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_warnings_are_told_apart() {
        let floats = "It seems object assemble_1 has floating regions. Please re-orient the object or enable support generation.";
        assert_eq!((Note::of(floats), named_piece(floats)), (Note::Floating, Some("assemble_1")));
        let build = "Unsupported overhangs were detected.\nModel \"a\" has 2 overhang region(s). Because \"Support on build plate only\" is enabled, supports cannot grow down to the build plate.";
        assert_eq!(Note::of(build), Note::OnlyFromPlate);
        assert_eq!(Note::of("A is too close to others, there may be collisions when printing."), Note::TooClose);
        assert_eq!((Note::of("Something new"), named_piece("Something new")), (Note::Unknown, None));
    }

    #[test]
    fn every_kind_has_words() {
        for note in KNOWN.iter().map(|(_, note)| *note).chain([Note::Unknown]) {
            for part in ["cause", "advice"] {
                let key = format!("finding.{}.{part}", note.key());
                assert_ne!(crate::text::fill(&key, &[]), key);
            }
        }
    }
}
