use std::ffi::OsStr;
use std::path::PathBuf;

use crate::download::HOSTS;
use crate::handler::SCHEMES;
use crate::place::safe_name;
use crate::text::text;

const LONGEST_LINK: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotALink,
    OtherSite,
    NotSecure,
    NotAProject,
    TooMany,
}

impl Refusal {
    pub fn message(self) -> String {
        text(match self {
            Self::NotALink => "refusal.not_a_link",
            Self::OtherSite => "refusal.other_site",
            Self::NotSecure => "refusal.not_secure",
            Self::NotAProject => "refusal.not_a_project",
            Self::TooMany => "refusal.too_many",
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Address {
    pub host: &'static str,
    target: String,
}

impl std::fmt::Debug for Address {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "https://{}/...", self.host)
    }
}

impl Address {
    pub fn read(text: &str) -> Result<Self, Refusal> {
        if text.len() > LONGEST_LINK
            || text.contains(|letter: char| letter.is_control() || letter == '\\')
        {
            return Err(Refusal::NotALink);
        }
        let (scheme, rest) = text.split_once("://").ok_or(Refusal::NotALink)?;
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, target) = rest.split_at(end);
        let host = authority.strip_suffix(":443").unwrap_or(authority);
        let host = HOSTS
            .into_iter()
            .find(|known| known.eq_ignore_ascii_case(host))
            .ok_or(Refusal::OtherSite)?;
        if !scheme.eq_ignore_ascii_case("https") {
            return Err(Refusal::NotSecure);
        }
        let target = target.split('#').next().unwrap_or_default();
        let target = if target.starts_with('/') {
            target.to_owned()
        } else {
            format!("/{target}")
        };
        Ok(Self {
            host,
            target: escape(&target),
        })
    }

    pub fn follow(&self, location: &str) -> Result<Self, Refusal> {
        match location.strip_prefix("//") {
            Some(rest) => Self::read(&format!("https://{rest}")),
            None if location.starts_with('/') => {
                Self::read(&format!("https://{}{location}", self.host))
            }
            None => Self::read(location),
        }
    }

    pub fn full(&self) -> String {
        format!("https://{}{}", self.host, self.target)
    }

    fn file(&self) -> &str {
        let path = self.target.split('?').next().unwrap_or_default();
        path.rsplit('/').next().unwrap_or_default()
    }
}

fn escape(target: &str) -> String {
    let mut escaped = String::with_capacity(target.len());
    for byte in target.bytes() {
        if byte.is_ascii_graphic() && !b"\"<>^`{|}".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            escaped.push_str(&format!("%{byte:02X}"));
        }
    }
    escaped
}

fn unescape(text: &str) -> Vec<u8> {
    let digit = |byte: Option<&u8>| byte.and_then(|byte| char::from(*byte).to_digit(16));
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(byte) = bytes.get(at) {
        match (*byte == b'%')
            .then(|| Some(digit(bytes.get(at + 1))? * 16 + digit(bytes.get(at + 2))?))
            .flatten()
        {
            Some(value) => {
                decoded.push(value as u8);
                at += 3;
            }
            None => {
                decoded.push(*byte);
                at += 1;
            }
        }
    }
    decoded
}

fn inside(link: &str) -> Option<&str> {
    let (scheme, rest) = link.split_once("://")?;
    if scheme.eq_ignore_ascii_case("bambustudioopen") {
        return Some(rest);
    }
    let rest = scheme.eq_ignore_ascii_case("bambustudio").then_some(rest)?;
    let (action, query) = rest.split_once('?')?;
    if !action.trim_end_matches('/').eq_ignore_ascii_case("open") {
        return None;
    }
    query
        .find("file=")
        .filter(|at| *at == 0 || query[..*at].ends_with('&'))
        .map(|at| &query[at + 5..])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub(crate) address: Address,
    name: String,
}

impl Link {
    pub fn read(link: &str) -> Result<Self, Refusal> {
        let link = link.trim();
        if link.len() > LONGEST_LINK {
            return Err(Refusal::NotALink);
        }
        let decoded = String::from_utf8(unescape(inside(link).ok_or(Refusal::NotALink)?))
            .map_err(|_| Refusal::NotALink)?;
        let (address, name) = decoded
            .split_once("&name=")
            .map_or((decoded.as_str(), ""), |(address, name)| (address, name));
        let address = Address::read(address)?;
        let last = String::from_utf8_lossy(&unescape(address.file())).into_owned();
        let name = safe_name(if name.trim().is_empty() { &last } else { name })
            .ok_or(Refusal::NotAProject)?;
        Ok(Self { address, name })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn host(&self) -> &'static str {
        self.address.host
    }
}

pub fn is_link(argument: &OsStr) -> bool {
    let scheme = argument
        .to_str()
        .and_then(|text| text.trim_start().split_once("://"))
        .map(|(scheme, _)| scheme);
    scheme.is_some_and(|scheme| {
        SCHEMES
            .iter()
            .any(|known| known.eq_ignore_ascii_case(scheme))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Argument {
    Link(String),
    File(PathBuf),
}

#[cfg(unix)]
fn from_bytes(bytes: Vec<u8>) -> std::ffi::OsString {
    std::os::unix::ffi::OsStringExt::from_vec(bytes)
}

#[cfg(windows)]
fn from_bytes(bytes: Vec<u8>) -> std::ffi::OsString {
    let path = String::from_utf8_lossy(&bytes).into_owned();
    path.strip_prefix('/').filter(|rest| rest.as_bytes().get(1) == Some(&b':')).map_or(path.clone(), str::to_owned).into()
}

pub fn argument(given: &OsStr) -> Argument {
    if is_link(given) {
        return Argument::Link(given.to_string_lossy().into_owned());
    }
    let local = given
        .to_str()
        .and_then(|text| text.strip_prefix("file://"))
        .filter(|path| path.starts_with('/'));
    Argument::File(local.map_or_else(
        || given.into(),
        |path| from_bytes(unescape(path)).into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENCODED: &str = "bambustudio://open?file=https%3A%2F%2Fmakerworld.bblmw.com%2Fmakerworld%2Fmodel%2FUS0%2F1%2Finstance%2Fabc.3mf%3Fexp%3D1%26key%3Da%252Bb%26name%3DVaso%20pequeno.3mf";

    #[test]
    fn links_of_the_site_are_read() {
        let link = Link::read(ENCODED).unwrap();
        assert_eq!(
            (link.name(), link.host()),
            ("Vaso pequeno.3mf", "makerworld.bblmw.com")
        );
        assert_eq!(
            link.address.full(),
            "https://makerworld.bblmw.com/makerworld/model/US0/1/instance/abc.3mf?exp=1&key=a%2Bb"
        );
        for same in [
            ENCODED.replace("open?", "open/?"),
            ENCODED.replace("bambustudio://open?file=", "bambustudioopen://"),
            ENCODED.replace("bambustudio:", "BambuStudio:"),
        ] {
            assert_eq!(Link::read(&same).unwrap(), link, "{same}");
        }
        let plain =
            Link::read("bambustudio://open?file=https://public-cdn.bblmw.com:443/a/b%20c.3mf?x=1")
                .unwrap();
        assert_eq!(
            (plain.name(), plain.address.full().as_str()),
            ("b c.3mf", "https://public-cdn.bblmw.com/a/b%20c.3mf?x=1")
        );
    }

    #[test]
    fn everything_else_is_refused() {
        let refused =
            |address: &str| Link::read(&format!("bambustudio://open?file={address}")).unwrap_err();
        for other in [
            "https://example.com/a.3mf",
            "https://makerworld.bblmw.com.example.com/a.3mf",
            "https://makerworld.bblmw.com@example.com/a.3mf",
            "https://user@makerworld.bblmw.com/a.3mf",
            "https://makerworld.bblmw.com:8443/a.3mf",
            "https://127.0.0.1/a.3mf",
            "https://[::1]/a.3mf",
            "https://sub.makerworld.bblmw.com/a.3mf",
        ] {
            assert_eq!(refused(other), Refusal::OtherSite, "{other}");
        }
        assert_eq!(
            refused("http://makerworld.bblmw.com/a.3mf"),
            Refusal::NotSecure
        );
        assert_eq!(
            refused("file://makerworld.bblmw.com/etc/passwd"),
            Refusal::NotSecure
        );
        assert_eq!(
            refused("https://makerworld.bblmw.com/a.exe"),
            Refusal::NotAProject
        );
        assert_eq!(
            refused("https://makerworld.bblmw.com/a.3mf%26name%3Drun.sh"),
            Refusal::NotAProject
        );
        assert_eq!(refused("/etc/passwd"), Refusal::NotALink);
        assert_eq!(
            refused("https://makerworld.bblmw.com/a%0D%0AHost:%20x.3mf"),
            Refusal::NotALink
        );
        assert_eq!(refused(&"a".repeat(9000)), Refusal::NotALink);
        for link in [
            "",
            "bambustudio://",
            "bambustudio://open",
            "bambustudio://delete?file=https://makerworld.bblmw.com/a.3mf",
            "https://makerworld.bblmw.com/a.3mf",
            "orcaslicer://open?file=x",
        ] {
            assert_eq!(Link::read(link).unwrap_err(), Refusal::NotALink, "{link}");
        }
    }

    #[test]
    fn redirects_stay_on_the_site() {
        let start = Address::read("https://makerworld.bblmw.com/a.3mf").unwrap();
        assert_eq!(
            start.follow("/b.3mf?x=1").unwrap().full(),
            "https://makerworld.bblmw.com/b.3mf?x=1"
        );
        assert_eq!(
            start.follow("//public-cdn.bblmw.com/c").unwrap().host,
            "public-cdn.bblmw.com"
        );
        assert_eq!(
            start.follow("https://example.com/c").unwrap_err(),
            Refusal::OtherSite
        );
        assert_eq!(
            start.follow("http://makerworld.bblmw.com/c").unwrap_err(),
            Refusal::NotSecure
        );
        assert!(start.follow("c.3mf").is_err());
    }

    #[test]
    fn signed_addresses_never_reach_a_log() {
        assert!(!format!("{:?}", Link::read(ENCODED).unwrap()).contains("key"));
    }

    #[test]
    fn arguments_are_links_or_files() {
        assert_eq!(
            argument(OsStr::new(ENCODED)),
            Argument::Link(ENCODED.to_owned())
        );
        assert_eq!(
            argument(OsStr::new("file:///tmp/a%20%C3%A7.3mf")),
            Argument::File("/tmp/a ç.3mf".into())
        );
        assert_eq!(
            argument(OsStr::new("a%20b.3mf")),
            Argument::File("a%20b.3mf".into())
        );
    }

    #[test]
    fn damaged_links_never_panic() {
        let mut seed = 7u64;
        for _ in 0..20_000 {
            let mut bytes = ENCODED.as_bytes().to_vec();
            for _ in 0..3 {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let at = (seed >> 33) as usize % bytes.len();
                bytes[at] = b"%/?&=:@#.\\ \xC3a0"[(seed >> 20) as usize % 14];
            }
            if let Ok(link) = Link::read(&String::from_utf8_lossy(&bytes)) {
                assert!(
                    HOSTS.contains(&link.host())
                        && link.address.full().is_ascii()
                        && !link.name().contains('/')
                );
            }
        }
    }
}
