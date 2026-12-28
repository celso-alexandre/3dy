use std::fs::{File, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const MOST_WATCHED: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "Known")]
pub struct Stamp {
    place: [u64; 2],
    changed: [u64; 2],
    size: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Known {
    Now { place: [u64; 2], changed: [u64; 2], size: u64 },
    Until0210 { device: u64, file: u64, size: u64, seconds: i64, nanoseconds: i64 },
}

impl From<Known> for Stamp {
    fn from(known: Known) -> Self {
        match known {
            Known::Now { place, changed, size } => Self { place, changed, size },
            Known::Until0210 { device, file, size, seconds, nanoseconds } => Self { place: [device, file], changed: [seconds, nanoseconds].map(|part| part.try_into().unwrap_or(0)), size },
        }
    }
}

fn since(time: io::Result<SystemTime>) -> Option<[u64; 2]> {
    let time = time.ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some([time.as_secs(), time.subsec_nanos().into()])
}

#[cfg(unix)]
fn place(_: Option<&File>, found: &Metadata) -> Option<[u64; 2]> {
    use std::os::unix::fs::MetadataExt;
    Some([found.dev(), found.ino()])
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn place(file: Option<&File>, _: &Metadata) -> Option<[u64; 2]> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut found: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let is_known = unsafe { GetFileInformationByHandle(file?.as_raw_handle(), &mut found) } != 0;
    is_known.then(|| [found.dwVolumeSerialNumber.into(), u64::from(found.nFileIndexHigh) << 32 | u64::from(found.nFileIndexLow)])
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Self> {
        #[cfg(windows)]
        if let Some(helper) = crate::helper() {
            return helper.stamp(path);
        }
        let found = std::fs::metadata(path).ok()?;
        let file = if cfg!(windows) && found.is_file() { Some(File::open(path).ok()?) } else { None };
        Self::from_details(file.as_ref(), &found)
    }

    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn of_file(file: &File) -> Option<Self> {
        Self::from_details(Some(file), &file.metadata().ok()?)
    }

    fn from_details(file: Option<&File>, found: &Metadata) -> Option<Self> {
        let changed = since(found.modified()).unwrap_or_default();
        found.is_file().then(|| place(file, found))?.map(|place| Self { place, changed, size: found.len() })
    }

    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn size(&self) -> u64 {
        self.size
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watched {
    pub path: PathBuf,
    pub stamp: Option<Stamp>,
}

impl Watched {
    pub fn is_current(&self) -> bool {
        self.stamp.is_some() && Stamp::of(&self.path) == self.stamp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stamp_kept_by_an_older_version_is_still_the_same_file() {
        let kept = r#"{"device":66306,"file":1234567,"size":31650,"seconds":1798000000,"nanoseconds":123456789}"#;
        let old: Stamp = serde_json::from_str(kept).expect("read");
        assert_eq!(old, Stamp { place: [66306, 1_234_567], changed: [1_798_000_000, 123_456_789], size: 31650 });
        let again: Stamp = serde_json::from_str(&serde_json::to_string(&old).expect("kept")).expect("read");
        assert_eq!(again, old);
    }

    #[test]
    fn a_changed_file_has_another_stamp() {
        let path = std::env::temp_dir().join(format!("3dy-stamp-{}", std::process::id()));
        std::fs::write(&path, "a").expect("written");
        let first = Stamp::of(&path);
        assert_eq!(first, Stamp::of_file(&File::open(&path).expect("opened")));
        std::fs::write(&path, "ab").expect("written");
        assert!(first.is_some() && first != Stamp::of(&path));
        std::fs::remove_file(path).expect("removed");
    }
}
