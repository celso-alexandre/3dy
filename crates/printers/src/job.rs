use std::io;

use crate::model::Kind;

const LONGEST_STEM: usize = 48;
const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
const MARK: &str = "_3dy";
const LENGTH: usize = 8;

pub(crate) fn random<const COUNT: usize>() -> io::Result<[u8; COUNT]> {
    let mut bytes = [0; COUNT];
    let mut filled = 0;
    while filled < COUNT {
        filled += rustix::rand::getrandom(&mut bytes[filled..], rustix::rand::GetRandomFlags::empty())?;
    }
    Ok(bytes)
}

pub(crate) fn letters<const COUNT: usize>(from: &[u8]) -> io::Result<String> {
    Ok(random::<COUNT>()?.iter().map(|byte| char::from(from[usize::from(*byte) % from.len()])).collect())
}

pub fn new_job() -> io::Result<String> {
    letters::<LENGTH>(LETTERS)
}

fn plain(letter: char) -> char {
    match letter {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'ê' | 'è' | 'ë' => 'e',
        'í' | 'î' | 'ì' | 'ï' => 'i',
        'ó' | 'ô' | 'õ' | 'ò' | 'ö' => 'o',
        'ú' | 'û' | 'ù' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        'Á' | 'À' | 'Â' | 'Ã' | 'Ä' => 'A',
        'É' | 'Ê' | 'È' | 'Ë' => 'E',
        'Í' | 'Î' | 'Ì' | 'Ï' => 'I',
        'Ó' | 'Ô' | 'Õ' | 'Ò' | 'Ö' => 'O',
        'Ú' | 'Û' | 'Ù' | 'Ü' => 'U',
        'Ç' => 'C',
        other if other.is_ascii_alphanumeric() || other == '-' => other,
        _ => ' ',
    }
}

fn ending(kind: Kind) -> &'static str {
    match kind {
        Kind::Gcode => ".gcode",
        Kind::Package => ".gcode.3mf",
    }
}

fn stem(label: &str) -> String {
    let words: String = label.chars().take(4 * LONGEST_STEM).map(plain).collect();
    let stem = words.split_whitespace().collect::<Vec<_>>().join("_");
    stem.trim_matches('-').chars().take(LONGEST_STEM).collect()
}

pub fn file_name(label: &str, job: &str, kind: Kind) -> String {
    let own = stem(label);
    let own = if own.is_empty() { stem(&crate::text::text("file.unnamed")) } else { own };
    let stem = if own.is_empty() { "plate" } else { &own };
    format!("{stem}{MARK}{job}{}", ending(kind))
}

pub fn job_in(name: &str) -> Option<&str> {
    let base = name.rsplit('/').next()?;
    let (_, rest) = base.rsplit_once(MARK)?;
    let job = rest.get(..LENGTH)?;
    let is_job = job.bytes().all(|byte| LETTERS.contains(&byte));
    let after = &rest[LENGTH..];
    (is_job && (after.is_empty() || after.starts_with('.'))).then_some(job)
}

pub fn is_ours(name: &str) -> bool {
    job_in(name).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_job_has_its_own_plain_name() {
        let (first, second) = (new_job().expect("random"), new_job().expect("random"));
        assert_ne!(first, second);
        let name = file_name("São Francisco: plate 1/2 ✓", &first, Kind::Gcode);
        assert_eq!(name, format!("Sao_Francisco_plate_1_2_3dy{first}.gcode"));
        assert_eq!(job_in(&format!("/sdcard/{name}")), Some(first.as_str()));
        assert!(file_name("../..", "abcdefgh", Kind::Package).ends_with("_3dyabcdefgh.gcode.3mf"));
        assert!(file_name(&"é".repeat(5000), &first, Kind::Package).len() < 80);
    }

    #[test]
    fn other_names_are_not_ours() {
        for name in ["", "a.gcode", "a_3dy.gcode", "a_3dyabc.gcode", "a_3dyABCDEFGH.gcode", "a_3dyabcdefghi.gcode", "_3dyéééé.gcode"] {
            assert!(!is_ours(name), "{name}");
        }
    }
}
