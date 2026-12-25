use std::collections::HashMap;
use std::path::Path;

use quick_xml::events::Event;
use serde_json::Value;
use slicer_package::{Package, PackageError};

use crate::text::{fill, text};

const MAIN_MODEL: &str = "3D/3dmodel.model";
const LONGEST_HEAD: usize = 4 << 20;
const LONGEST_VALUE: usize = 300;
const MOST_ORIGINALS: usize = 20;

const FREE: [&str; 9] = ["cc0", "cc", "public", "domain", "universal", "zero", "dedication", "creative", "commons"];
const WITH_CREDIT: [&str; 13] = [
    "cc", "by", "sa", "attribution", "sharealike", "share", "alike", "creative", "commons", "international", "license", "unported", "v4",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selling {
    Yes,
    WithCredit,
    CheckLicense,
    NeedsAuthor,
    No,
    Unknown,
}

impl Selling {
    pub fn of(license: &str) -> Self {
        let license = license.to_lowercase();
        let words: Vec<&str> = license
            .split(|letter: char| !letter.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        let has = |word: &str| words.contains(&word);
        let is_only = |known: &[&str]| {
            words.iter().all(|word| known.contains(word) || word.bytes().all(|byte| byte.is_ascii_digit()))
        };
        let says = |part: &str| words.join("").contains(part);
        if has("nc") || says("noncommercial") {
            Self::No
        } else if (has("cc0") || says("publicdomain")) && is_only(&FREE) {
            Self::Yes
        } else if has("community") {
            Self::Unknown
        } else if says("standarddigitalfile") || has("exclusive") {
            Self::NeedsAuthor
        } else if has("nd") || says("noderiv") {
            Self::CheckLicense
        } else if (has("by") || has("attribution")) && is_only(&WITH_CREDIT) {
            Self::WithCredit
        } else {
            Self::Unknown
        }
    }

    pub fn answer(self) -> String {
        text(match self {
            Self::Yes => "selling.yes.answer",
            Self::WithCredit => "selling.with_credit.answer",
            Self::CheckLicense => "selling.check_license.answer",
            Self::NeedsAuthor => "selling.needs_author.answer",
            Self::No => "selling.no.answer",
            Self::Unknown => "selling.unknown.answer",
        })
    }

    pub fn reason(self) -> String {
        text(match self {
            Self::Yes => "selling.yes.reason",
            Self::WithCredit => "selling.with_credit.reason",
            Self::CheckLicense => "selling.check_license.reason",
            Self::NeedsAuthor => "selling.needs_author.reason",
            Self::No => "selling.no.reason",
            Self::Unknown => "selling.unknown.reason",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Original {
    pub author: String,
    pub page: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Credit {
    pub title: String,
    pub author: String,
    pub license: String,
    pub model: String,
    pub originals: Vec<Original>,
}

impl Credit {
    pub fn read(path: &Path) -> Result<Option<Self>, PackageError> {
        Package::read(path).map(|package| Self::of(&package))
    }

    pub fn of(package: &Package) -> Option<Self> {
        let content = package.bytes(MAIN_MODEL).ok()?;
        let end = content
            .windows(10)
            .position(|window| window == b"<resources")
            .unwrap_or(content.len())
            .min(LONGEST_HEAD);
        let mut values = metadata(&content[..end]);
        let mut take = |name: &str| {
            values
                .remove(name)
                .map(|value| tidy(&value))
                .unwrap_or_default()
        };
        let (title, author, license, model) = (
            take("Title"),
            take("Designer"),
            take("License"),
            take("DesignModelId"),
        );
        let mut originals = Vec::new();
        for name in ["CopyRight", "Copyright"] {
            if originals.is_empty() {
                originals = values
                    .remove(name)
                    .map(|value| originals_in(&value))
                    .unwrap_or_default();
            }
        }
        let is_from_someone =
            !author.is_empty() || !license.is_empty() || !model.is_empty() || !originals.is_empty();
        is_from_someone.then_some(Self {
            title,
            author,
            license,
            model,
            originals,
        })
    }

    pub fn selling(&self) -> Selling {
        Selling::of(&self.license)
    }

    pub fn author_line(&self) -> String {
        if self.author.is_empty() {
            text("credit.unknown_author")
        } else {
            fill("credit.author", &[("author", &self.author)])
        }
    }

    pub fn license_line(&self) -> String {
        if self.license.is_empty() {
            text("credit.no_license")
        } else {
            fill("credit.license", &[("license", &self.license)])
        }
    }

    pub fn search_page(&self) -> Option<String> {
        let words = if self.title.is_empty() {
            &self.author
        } else {
            &self.title
        };
        if words.is_empty() {
            return None;
        }
        let mut address = String::from("https://makerworld.com/search/models?keyword=");
        for byte in words.bytes() {
            if byte.is_ascii_alphanumeric() {
                address.push(char::from(byte))
            } else {
                address.push_str(&format!("%{byte:02X}"))
            }
        }
        Some(address)
    }
}

fn metadata(head: &[u8]) -> HashMap<String, String> {
    let mut reader = quick_xml::Reader::from_reader(head);
    reader.config_mut().check_end_names = false;
    let mut values = HashMap::new();
    let mut open: Option<(String, String)> = None;
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        let Ok(event) = reader.read_event_into(&mut buffer) else {
            return values;
        };
        match event {
            Event::Eof => return values,
            Event::Start(tag) if tag.local_name().as_ref() == "metadata" => {
                let name = tag
                    .try_get_attribute("name")
                    .ok()
                    .flatten()
                    .map(|name| name.value.into_owned());
                open = name.map(|name| (name, String::new()));
            }
            Event::End(tag) if tag.local_name().as_ref() == "metadata" => {
                if let Some((name, value)) = open.take() {
                    values.entry(name).or_insert(value);
                }
            }
            Event::Text(part) => {
                if let Some((_, value)) = &mut open {
                    value.push_str(&part);
                }
            }
            Event::CData(part) => {
                if let Some((_, value)) = &mut open {
                    value.push_str(&quick_xml::escape::escape(&*part));
                }
            }
            Event::GeneralRef(part) => {
                if let Some((_, value)) = &mut open {
                    value.push_str(&format!("&{};", &*part));
                }
            }
            _ => {}
        }
    }
}

fn plain(value: &str) -> String {
    let once = quick_xml::escape::unescape(value)
        .map_or_else(|_| value.to_owned(), |value| value.into_owned());
    quick_xml::escape::unescape(&once).map_or_else(|_| once.clone(), |value| value.into_owned())
}

fn tidy(value: &str) -> String {
    let words: Vec<String> = plain(value)
        .split_whitespace()
        .map(|word| word.chars().filter(|letter| !letter.is_control()).collect())
        .collect();
    words.join(" ").chars().take(LONGEST_VALUE).collect()
}

fn originals_in(value: &str) -> Vec<Original> {
    let mut found: Value = serde_json::from_str(plain(value).trim()).unwrap_or_default();
    if let Value::String(inner) = &found {
        found = serde_json::from_str(inner).unwrap_or_default();
    }
    let entries = found.as_array().map(Vec::as_slice).unwrap_or_default();
    let field = |entry: &Value, name: &str| entry[name].as_str().map(tidy).unwrap_or_default();
    entries
        .iter()
        .take(MOST_ORIGINALS)
        .map(|entry| {
            let page = field(entry, "link");
            let is_known = page.starts_with("https://makerworld.com/")
                && page.bytes().all(|byte| byte.is_ascii_graphic());
            Original {
                author: field(entry, "author"),
                page: is_known.then_some(page),
            }
        })
        .filter(|original| !original.author.is_empty() || original.page.is_some())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credit(head: &str) -> Option<Credit> {
        let mut package = Package::new();
        package.set(MAIN_MODEL, format!("<?xml version=\"1.0\"?>\n<model xmlns=\"x\">{head}<resources><object/></resources></model>").into_bytes());
        Credit::of(&package)
    }

    #[test]
    fn licenses_found_in_real_files_are_answered() {
        for (license, selling) in [
            ("Standard Digital File License", Selling::NeedsAuthor),
            ("MakerWorld Exclusive License", Selling::NeedsAuthor),
            (
                "Standard Digital File License - Community Use",
                Selling::Unknown,
            ),
            ("BY-NC-SA", Selling::No),
            ("CC BY-NC-ND", Selling::No),
            ("BY-NC", Selling::No),
            ("Creative Commons Attribution-NonCommercial", Selling::No),
            ("BY-ND", Selling::CheckLicense),
            (
                "Creative Commons Attribution-NoDerivatives",
                Selling::CheckLicense,
            ),
            ("BY", Selling::WithCredit),
            ("BY-SA", Selling::WithCredit),
            ("CC0", Selling::Yes),
            ("Public Domain", Selling::Yes),
            ("CXY-SL", Selling::Unknown),
            ("", Selling::Unknown),
            ("Baby license", Selling::Unknown),
            ("All rights reserved by Ana", Selling::Unknown),
            ("Public domain, except the logo", Selling::Unknown),
            ("CC BY 4.0 International", Selling::WithCredit),
            ("CC0 1.0 Universal", Selling::Yes),
        ] {
            assert_eq!(Selling::of(license), selling, "{license}");
        }
    }

    #[test]
    fn author_and_license_come_from_the_file() {
        let found = credit(
            "<metadata name=\"Title\">Vase &amp;amp; lid</metadata><metadata name=\"Designer\"> Ana\n Lima </metadata><metadata name=\"License\">BY</metadata><metadata name=\"DesignModelId\">US1</metadata><metadata name=\"CopyRight\">&quot;[{\\&quot;link\\&quot;:\\&quot;https://makerworld.com/models/12-vase\\&quot;,\\&quot;author\\&quot;:\\&quot;Bia\\&quot;}]&quot;</metadata>",
        )
        .unwrap();
        assert_eq!(
            (found.title.as_str(), found.author.as_str(), found.selling()),
            ("Vase & lid", "Ana Lima", Selling::WithCredit)
        );
        assert_eq!(
            found.originals,
            [Original {
                author: "Bia".into(),
                page: Some("https://makerworld.com/models/12-vase".into())
            }]
        );
        assert_eq!(
            found.search_page().unwrap(),
            "https://makerworld.com/search/models?keyword=Vase%20%26%20lid"
        );
    }

    #[test]
    fn own_files_and_damage_have_no_credit() {
        assert_eq!(
            credit(
                "<metadata name=\"Designer\"></metadata><metadata name=\"License\"/><metadata name=\"Copyright\">[]</metadata>"
            ),
            None
        );
        assert_eq!(
            credit("<metadata name=\"Copyright\">Copyright (c) 3MF Consortium</metadata>"),
            None
        );
        assert_eq!(credit("<metadata name=\"Desig"), None);
        assert_eq!(Credit::of(&Package::new()), None);
        let foreign = credit("<metadata name=\"CopyRight\">[{\"link\":\"javascript:alert(1)\",\"author\":\"Eva\"}]</metadata>").unwrap();
        assert_eq!(
            foreign.originals,
            [Original {
                author: "Eva".into(),
                page: None
            }]
        );
    }
}
