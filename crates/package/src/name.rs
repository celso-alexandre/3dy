use crate::PackageError;

const CP437_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

pub fn decode(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(name) => name.to_owned(),
        Err(_) => raw
            .iter()
            .map(|byte| match byte.checked_sub(128) {
                None => char::from(*byte),
                Some(position) => CP437_HIGH
                    .chars()
                    .nth(usize::from(position))
                    .unwrap_or(char::REPLACEMENT_CHARACTER),
            })
            .collect(),
    }
}

pub fn normalize(name: &str) -> Result<String, PackageError> {
    let unsafe_name = || PackageError::UnsafeName(name.chars().take(200).collect());
    if name.is_empty() || name.contains('\0') {
        return Err(unsafe_name());
    }
    let is_directory = name.ends_with(['/', '\\']);
    let mut normalized = String::with_capacity(name.len());
    for segment in name.split(['/', '\\']) {
        if segment == ".." {
            return Err(unsafe_name());
        }
        if segment.is_empty() || segment == "." {
            continue;
        }
        if normalized.is_empty() {
            let bytes = segment.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                return Err(unsafe_name());
            }
        } else {
            normalized.push('/');
        }
        normalized.push_str(segment);
    }
    if normalized.is_empty() {
        normalized.push('.');
    }
    if is_directory {
        normalized.push('/');
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_of_one_path_are_equal() {
        for name in [
            "a/b.xml",
            "/a/b.xml",
            "\\a\\b.xml",
            "a\\b.xml",
            "./a//b.xml",
            "a/./b.xml",
        ] {
            assert_eq!(normalize(name).unwrap(), "a/b.xml");
        }
        assert_eq!(normalize("a\\").unwrap(), "a/");
        assert_eq!(normalize("./").unwrap(), "./");
        assert_eq!(normalize("a/..b").unwrap(), "a/..b");
    }

    #[test]
    fn escapes_are_rejected() {
        for name in [
            "",
            "..",
            "../a",
            "a/../../b",
            "a\\..\\b",
            "/..",
            "C:\\a",
            "c:a",
            "/C:/a",
            "a\0b",
        ] {
            assert!(
                matches!(normalize(name), Err(PackageError::UnsafeName(_))),
                "{name:?}"
            );
        }
    }

    #[test]
    fn old_code_page_is_decoded() {
        assert_eq!(CP437_HIGH.chars().count(), 128);
        assert_eq!(decode(b"fa\x87ade.png"), "façade.png");
        assert_eq!(decode("façade.png".as_bytes()), "façade.png");
        assert_eq!(decode(b"\xff"), "\u{a0}");
    }
}
