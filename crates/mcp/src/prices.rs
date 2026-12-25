use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::{Mutex, PoisonError};

use slicer_model::Color;

pub type Cents = u64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prices {
    normal: BTreeMap<String, Cents>,
    own: BTreeMap<(String, [u8; 3]), Cents>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PriceFor {
    Material(String),
    Roll { material: String, color: Color },
}

pub fn material(kind: &str) -> String {
    let upper = kind.trim().to_uppercase();
    let words = || upper.split(|letter: char| !letter.is_ascii_alphanumeric());
    let base = ["PETG", "PLA"].into_iter().find(|base| words().any(|word| word.starts_with(base)));
    base.map_or_else(|| upper.clone(), str::to_owned)
}

fn roll(kind: &str, color: Color) -> (String, [u8; 3]) {
    (kind.trim().to_uppercase(), [color.red, color.green, color.blue])
}

pub fn cents(amount: f64) -> Option<Cents> {
    let cents = (amount * 100.0).round();
    (1.0..1e9).contains(&cents).then_some(cents as Cents)
}

pub fn amount(cents: Cents) -> f64 {
    cents as f64 / 100.0
}

fn read_amount(text: &str) -> Option<Cents> {
    let (whole, fraction) = text.trim().split_once(',').unwrap_or((text.trim(), "0"));
    let whole: u64 = whole.replace('.', "").parse().ok().filter(|whole| *whole < 1_000_000)?;
    let digits = fraction.len();
    let fraction: u64 = fraction.parse().ok()?;
    let fraction = match digits {
        1 => fraction * 10,
        2 => fraction,
        _ => return None,
    };
    Some(whole * 100 + fraction).filter(|cents| *cents > 0)
}

fn write_amount(cents: Cents) -> String {
    format!("{},{:02}", cents / 100, cents % 100)
}

impl Prices {
    pub fn standard_path() -> Option<PathBuf> {
        let own = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
        let base = own.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
        Some(base.join("3dy/filament-prices.tsv"))
    }

    pub fn get(&self, which: &PriceFor) -> Option<Cents> {
        match which {
            PriceFor::Material(material) => self.normal(material),
            PriceFor::Roll { material, color } => self.own(material, *color),
        }
    }

    pub fn set(&mut self, which: &PriceFor, price: Option<Cents>) -> Option<Cents> {
        match which {
            PriceFor::Material(material) => self.set_normal(material, price),
            PriceFor::Roll { material, color } => self.set_own(material, *color, price),
        }
    }

    pub fn of(&self, kind: &str, color: Color) -> Option<Cents> {
        self.own(kind, color).or_else(|| self.normal(kind))
    }

    pub fn normal(&self, kind: &str) -> Option<Cents> {
        self.normal.get(&material(kind)).copied()
    }

    pub fn own(&self, kind: &str, color: Color) -> Option<Cents> {
        self.own.get(&roll(kind, color)).copied()
    }

    pub fn set_normal(&mut self, kind: &str, price: Option<Cents>) -> Option<Cents> {
        match price {
            Some(price) => self.normal.insert(material(kind), price),
            None => self.normal.remove(&material(kind)),
        }
    }

    pub fn set_own(&mut self, kind: &str, color: Color, price: Option<Cents>) -> Option<Cents> {
        match price {
            Some(price) => self.own.insert(roll(kind, color), price),
            None => self.own.remove(&roll(kind, color)),
        }
    }

    pub fn all_normal(&self) -> impl Iterator<Item = (&str, Cents)> {
        self.normal.iter().map(|(kind, price)| (kind.as_str(), *price))
    }

    pub fn all_own(&self) -> impl Iterator<Item = (&str, [u8; 3], Cents)> {
        self.own.iter().map(|((kind, color), price)| (kind.as_str(), *color, *price))
    }

    pub fn rescued(path: &Path) -> (Self, Option<PathBuf>) {
        let bytes = match std::fs::read(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return (Self::default(), None),
            other => other.unwrap_or_default(),
        };
        if let Ok(text) = std::str::from_utf8(&bytes)
            && !bytes.is_empty()
        {
            return (Self::read(text), None);
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        let aside = path.with_extension(format!("damaged-{now}.tsv"));
        let kept = std::fs::rename(path, &aside).is_ok().then_some(aside);
        (Self::read(&String::from_utf8_lossy(&bytes)), kept)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        match std::fs::read_to_string(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            text => Ok(Self::read(&text?)),
        }
    }

    fn read(text: &str) -> Self {
        let mut prices = Self::default();
        for line in text.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            match fields[..] {
                ["default", kind, price] => drop(prices.set_normal(kind, read_amount(price))),
                ["roll", kind, color, price] => {
                    if let Ok(color) = u32::from_str_radix(color, 16) {
                        let [_, red, green, blue] = color.to_be_bytes();
                        prices.set_own(kind, Color { red, green, blue, alpha: 255 }, read_amount(price));
                    }
                }
                _ => {}
            }
        }
        prices
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut text = String::new();
        for (kind, price) in &self.normal {
            text += &format!("default\t{}\t{}\n", kind.replace(['\t', '\n', '\r'], " "), write_amount(*price));
        }
        for ((kind, [red, green, blue]), price) in &self.own {
            let kind = kind.replace(['\t', '\n', '\r'], " ");
            text += &format!("roll\t{kind}\t{red:02X}{green:02X}{blue:02X}\t{}\n", write_amount(*price));
        }
        let folder = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)?;
        let partial = path.with_extension(format!("partial-{}", std::process::id()));
        let written = std::fs::write(&partial, text)
            .and_then(|()| std::fs::File::open(&partial)?.sync_all())
            .and_then(|()| std::fs::rename(&partial, path));
        if written.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        written
    }
}

#[derive(Debug)]
pub struct PriceFile {
    path: PathBuf,
    written: Mutex<u64>,
}

pub struct PriceJob {
    file: Arc<PriceFile>,
    prices: Prices,
    version: u64,
}

impl PriceFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path, written: Mutex::new(0) }
    }

    pub fn job(self: &Arc<Self>, prices: Prices, version: u64) -> PriceJob {
        PriceJob { file: self.clone(), prices, version }
    }
}

impl PriceJob {
    pub fn run(self) -> io::Result<()> {
        let mut written = self.file.written.lock().unwrap_or_else(PoisonError::into_inner);
        if *written < self.version {
            self.prices.save(&self.file.path)?;
            *written = self.version;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BROWN: Color = Color { red: 138, green: 88, blue: 50, alpha: 255 };
    const PINK: Color = Color { red: 246, green: 180, blue: 200, alpha: 255 };

    #[test]
    fn a_roll_keeps_its_own_price_when_the_normal_one_changes() {
        let mut prices = Prices::default();
        assert_eq!(prices.of("PLA", BROWN), None);
        prices.set_normal("PLA Silk", cents(130.0));
        prices.set_own("PLA", BROWN, cents(200.0));
        assert_eq!(prices.set_normal("PLA", cents(110.5)), Some(13_000));
        assert_eq!((prices.of("PLA", BROWN), prices.of("PLA-CF", PINK)), (Some(20_000), Some(11_050)));
        assert_eq!(prices.of("PETG", PINK), None);
        prices.set_own("PLA", BROWN, None);
        assert_eq!(prices.of("PLA", BROWN), Some(11_050));
    }

    #[test]
    fn the_file_survives_a_restart_and_reads_grouped_numbers() {
        let folder = std::env::temp_dir().join(format!("slicer-prices-{}", std::process::id()));
        let path = folder.join("prices.tsv");
        assert_eq!(Prices::load(&path).expect("missing is empty"), Prices::default());
        let mut prices = Prices::default();
        prices.set_normal("PETG", cents(1234.56));
        prices.set_own("PLA\tSilk", PINK, cents(89.9));
        prices.save(&path).expect("saved");
        assert_eq!(Prices::load(&path).expect("read").normal("PETG"), Some(123_456));
        std::fs::write(&path, "default\tPLA\t1.234,5\nroll\tPLA\tzz\t1\nbroken\n").expect("written");
        assert_eq!(Prices::load(&path).expect("read").normal("PLA"), Some(123_450));
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
