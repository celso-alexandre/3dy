use crate::{Language, current};

pub fn decimal(text: &str) -> String {
    text.replace('.', &current().decimal.to_string())
}

pub fn plain_number(text: &str) -> String {
    text.chars().filter(|letter| !letter.is_whitespace()).map(|letter| if letter == ',' { '.' } else { letter }).collect()
}

pub fn grouped(whole: u64) -> String {
    let digits = whole.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(current().group);
        }
        text.push(digit);
    }
    text
}

pub fn read_grouped(text: &str) -> Option<(u64, &str)> {
    read(current(), text)
}

fn read<'a>(language: &Language, text: &'a str) -> Option<(u64, &'a str)> {
    let (whole, fraction) = text.split_once(language.decimal).unwrap_or((text, "0"));
    let is_group = |letter: char| letter == language.group || language.group.is_whitespace() && letter.is_whitespace();
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let groups: Vec<&str> = whole.split(is_group).collect();
    let is_grouped = groups.len() == 1 || groups[0].len() <= 3 && groups[1..].iter().all(|group| group.len() == 3);
    if !digits(fraction) || !is_grouped || !groups.iter().all(|group| digits(group)) {
        return None;
    }
    Some((groups.concat().parse().ok()?, fraction))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_language_reads_its_own_numbers() {
        let of = |code: &str, text: &'static str| read(crate::named(code).expect("known"), text);
        assert_eq!(of("pt-BR", "1.234,56"), Some((1234, "56")));
        assert_eq!(of("en", "1,234.56"), Some((1234, "56")));
        assert_eq!((of("pt-BR", "1.23,4"), of("en", "89,90"), of("en", "")), (None, None, None));
    }
}
