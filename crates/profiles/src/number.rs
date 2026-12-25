const DIGITS: i32 = 6;

pub fn text(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    if !value.is_finite() {
        return value.to_string();
    }
    let scientific = format!("{value:.*e}", (DIGITS - 1) as usize);
    let Some((digits, exponent)) = scientific.split_once('e') else { return scientific };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (-4..DIGITS).contains(&exponent) {
        return trimmed(&format!("{value:.*}", (DIGITS - 1 - exponent).max(0) as usize));
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{}e{sign}{:02}", trimmed(digits), exponent.abs())
}

fn trimmed(text: &str) -> String {
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text.to_owned() }
}

pub fn parse(text: &str) -> Option<f64> {
    text.trim().trim_end_matches('%').trim().parse().ok().filter(|number: &f64| number.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_look_like_the_ones_the_engine_writes() {
        for (value, expected) in [
            (0.2, "0.2"),
            (0.1 + 0.2, "0.3"),
            (99999.0, "99999"),
            (1234567.0, "1.23457e+06"),
            (0.00001, "1e-05"),
            (-0.85, "-0.85"),
            (0.036, "0.036"),
            (100.0, "100"),
            (999999.5, "1e+06"),
        ] {
            assert_eq!(text(value), expected);
        }
    }
}
