pub use slicer_mcp::Cents;

pub fn parse(text: &str) -> Option<Cents> {
    let text = text.trim().trim_start_matches('$').trim();
    let (whole, fraction) = text.split_once(',').unwrap_or((text, "0"));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(fraction) || fraction.len() > 2 {
        return None;
    }
    let groups: Vec<&str> = whole.split('.').collect();
    let grouped = groups.len() == 1 || (groups[0].len() <= 3 && groups[1..].iter().all(|g| g.len() == 3));
    if !groups.iter().all(|g| digits(g)) || !grouped {
        return None;
    }
    let units: u64 = groups.concat().parse().ok().filter(|r| *r < 1_000_000)?;
    let cents = fraction.parse::<u64>().ok()? * if fraction.len() == 1 { 10 } else { 1 };
    Some(units * 100 + cents).filter(|total| *total > 0)
}

pub fn plain(cents: Cents) -> String {
    let digits = (cents / 100).to_string();
    let mut whole = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            whole.push('.');
        }
        whole.push(digit);
    }
    if cents.is_multiple_of(100) { whole } else { format!("{whole},{:02}", cents % 100) }
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct Sliced {
    pub seconds: u64,
    pub energy: Cents,
    pub filaments: Vec<(f64, Option<Cents>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Amount<T> {
    Known(T),
    NotSliced { plates: usize },
    MissingPrice { filaments: usize },
}

#[derive(Debug, PartialEq)]
pub struct Totals {
    pub seconds: Amount<u64>,
    pub grams: Amount<f64>,
    pub cost: Amount<Cents>,
}

pub fn totals(plates: &[Option<Sliced>]) -> Totals {
    let missing = plates.iter().filter(|p| p.is_none()).count();
    if missing > 0 || plates.is_empty() {
        let plates = missing.max(1);
        return Totals { seconds: Amount::NotSliced { plates }, grams: Amount::NotSliced { plates }, cost: Amount::NotSliced { plates } };
    }
    let plates = || plates.iter().flatten();
    let used = || plates().flat_map(|p| &p.filaments).filter(|(grams, _)| *grams > 0.0);
    let unpriced = used().filter(|(_, price)| price.is_none()).count();
    let material: f64 = used().filter_map(|(grams, price)| Some(grams * (*price)? as f64 / 1000.0)).sum();
    Totals {
        seconds: Amount::Known(plates().map(|p| p.seconds).sum()),
        grams: Amount::Known(used().map(|(grams, _)| grams).sum()),
        cost: if unpriced > 0 {
            Amount::MissingPrice { filaments: unpriced }
        } else {
            Amount::Known(material.round() as Cents + plates().map(|p| p.energy).sum::<Cents>())
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brazilian_numbers() {
        for (text, cents) in [("130", 13_000), ("89,9", 8_990), ("89,90", 8_990), ("1.234,56", 123_456), ("$ 1.000", 100_000), ("0,50", 50)] {
            assert_eq!(parse(text), Some(cents), "{text}");
        }
        for text in ["", "0", "abc", "12a", "130.5", "1.23,4", "1,2,3", "1,234", "-5", ",5", "5,", "1..000", "9999999"] {
            assert_eq!(parse(text), None, "{text}");
        }
        for cents in [13_000, 8_990, 123_456, 50, 9_999_999] {
            assert_eq!(parse(&plain(cents)), Some(cents));
        }
        assert_eq!(plain(123_450), "1.234,50");
    }

    fn sliced(seconds: u64, filaments: &[(f64, Option<Cents>)]) -> Option<Sliced> {
        Some(Sliced { seconds, energy: 150, filaments: filaments.to_vec() })
    }

    #[test]
    fn each_filament_uses_its_own_price_and_plates_add_up() {
        let first = sliced(3600, &[(100.0, Some(13_000)), (50.0, Some(20_000))]);
        assert_eq!(totals(std::slice::from_ref(&first)).cost, Amount::Known(2_450));
        let both = totals(&[first, sliced(60, &[(10.0, Some(13_000)), (0.0, None)])]);
        assert_eq!(both, Totals { seconds: Amount::Known(3660), grams: Amount::Known(160.0), cost: Amount::Known(2_730) });
    }

    #[test]
    fn a_missing_plate_or_price_never_gives_a_partial_number() {
        let good = sliced(60, &[(100.0, Some(13_000))]);
        let missing = totals(&[good.clone(), None, None]);
        assert_eq!(missing.seconds, Amount::NotSliced { plates: 2 });
        assert_eq!(missing.grams, Amount::NotSliced { plates: 2 });
        assert_eq!(missing.cost, Amount::NotSliced { plates: 2 });
        let unpriced = totals(&[good, sliced(60, &[(5.0, None)])]);
        assert_eq!(unpriced.cost, Amount::MissingPrice { filaments: 1 });
        assert_eq!(unpriced.grams, Amount::Known(105.0));
        assert_eq!(totals(&[]).cost, Amount::NotSliced { plates: 1 });
    }
}
