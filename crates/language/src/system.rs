use std::sync::OnceLock;

use crate::{ENGLISH, LANGUAGES, Language, named};

pub const VARIABLE: &str = "THREEDY_LANGUAGE";
static TOLD: OnceLock<String> = OnceLock::new();

pub fn told_by_the_system(name: Option<String>) {
    if let Some(name) = name {
        let _ = TOLD.set(name);
    }
}

fn matching(locale: &str) -> Option<&'static Language> {
    let plain = locale.split(['.', '@']).next()?.replace('_', "-");
    let (own, place) = plain.split_once('-').unwrap_or((&plain, ""));
    let own = own.to_lowercase();
    if own == "zh" {
        let is_traditional = ["TW", "HK", "MO", "Hant"].iter().any(|known| place.contains(known));
        return named(if is_traditional { "zh-TW" } else { "zh-CN" });
    }
    LANGUAGES.iter().find(|language| language.code.split('-').next() == Some(&own))
}

fn from_file(text: &str) -> Option<String> {
    let value = |name: &str| text.lines().find_map(|line| line.trim().strip_prefix(name)?.strip_prefix('=').map(|value| value.trim_matches(['"', '\'']).to_owned()));
    value("LC_MESSAGES").or_else(|| value("LANG"))
}

fn decide(asked: Option<&str>, locale: Option<String>) -> &'static Language {
    asked.and_then(named).or_else(|| matching(&locale?)).unwrap_or(&LANGUAGES[ENGLISH])
}

pub fn of_system() -> &'static Language {
    let set = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let locale = TOLD.get().cloned().or_else(|| ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(set));
    let locale = locale.or_else(|| from_file(&std::fs::read_to_string("/etc/locale.conf").ok()?));
    decide(set(VARIABLE).as_deref(), locale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_locale_picks_the_language_and_the_rest_is_english() {
        let code = |locale: &str| decide(None, Some(locale.to_owned())).code;
        assert_eq!((code("pt_BR.UTF-8"), code("pt_PT"), code("en_GB.UTF-8"), code("C.UTF-8"), code("xx")), ("pt-BR", "pt-BR", "en", "en", "en"));
        assert_eq!((code("pt-BR"), code("de-AT"), code("zh-Hant-TW"), code("zh-Hans-CN"), code("en-US")), ("pt-BR", "de", "zh-TW", "zh-CN", "en"), "the names Windows and the Mac give");
        assert_eq!(decide(Some("pt-BR"), Some("en_US".to_owned())).code, "pt-BR");
        assert_eq!(decide(None, None).code, "en");
        assert_eq!(from_file("# x\nLANG=\"pt_BR.UTF-8\"\n").as_deref(), Some("pt_BR.UTF-8"));
    }
}
