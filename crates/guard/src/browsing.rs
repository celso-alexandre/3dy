use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use crate::Link;

const PROGRAM: &str = include_str!("browser.py");
const LONGEST_ADDRESS: usize = 4096;
const LONGEST_LINE: usize = 32 << 10;

fn is_page(address: &str) -> bool {
    address.starts_with("https://") && address.len() <= LONGEST_ADDRESS && address.bytes().all(|byte| byte.is_ascii_graphic())
}

fn is_command(words: &str) -> bool {
    let mut parts = words.splitn(3, ' ');
    let is_numbered = parts.next().is_some_and(|number| number.parse::<u32>().is_ok());
    let is_new = matches!(parts.next(), Some("new" | "go"));
    is_numbered && !words.contains(['\n', '\r']) && (!is_new || parts.next().is_some_and(is_page))
}

fn private(folder: PathBuf) -> io::Result<PathBuf> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    Ok(folder)
}

fn home() -> io::Result<PathBuf> {
    let own = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
    let base = own.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")));
    private(base.ok_or_else(|| io::Error::other("no home folder"))?.join("3dy/web"))
}

fn downloads() -> io::Result<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or_else(|| io::Error::other("no home folder"))?);
    let told = crate::outside::program("xdg-user-dir").arg("DOWNLOAD").output().ok();
    let told = told.and_then(|answer| String::from_utf8(answer.stdout).ok()).map(|text| PathBuf::from(text.trim()));
    let folder = told.filter(|path| path.is_absolute() && *path != home).unwrap_or_else(|| home.join("Downloads"));
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

fn command(socket: &OwnedFd, profile: &Path, arriving: &Path) -> Command {
    let mut command = crate::outside::program("bwrap");
    command.args(["--unshare-user", "--unshare-pid", "--unshare-ipc", "--unshare-uts", "--die-with-parent", "--new-session", "--clearenv"]);
    command.args(["--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64"]);
    command.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--tmpfs", "/run", "--dir", "/run/own"]);
    for kept in ["/etc/resolv.conf", "/etc/hosts", "/etc/nsswitch.conf", "/etc/ssl", "/etc/pki", "/etc/crypto-policies", "/etc/fonts", "/etc/ld.so.cache", "/etc/localtime", "/etc/gtk-3.0", "/etc/vulkan", "/etc/egl", "/etc/glvnd", "/etc/OpenCL", "/run/systemd/resolve", "/sys/dev/char", "/sys/devices", "/sys/class/drm", "/sys/module/nvidia"] {
        command.args(["--ro-bind-try", kept, kept]);
    }
    command.args(["--dev-bind-try", "/dev/dri", "/dev/dri"]);
    for device in ["/dev/nvidia0", "/dev/nvidiactl", "/dev/nvidia-modeset", "/dev/nvidia-uvm", "/dev/nvidia-uvm-tools"] {
        command.args(["--dev-bind-try", device, device]);
    }
    command.arg("--bind").args([profile, profile]).arg("--bind").args([arriving, arriving]);
    let language = std::env::var("LANG").unwrap_or_else(|_| "C.UTF-8".into());
    let own = profile.to_string_lossy().into_owned();
    for (name, value) in [("PATH", "/usr/bin"), ("LANG", &language), ("HOME", &own), ("XDG_RUNTIME_DIR", "/run/own"), ("GDK_BACKEND", "wayland"), ("NO_AT_BRIDGE", "1"), ("PROFILE", &own), ("DOWNLOADS", &arriving.to_string_lossy()), ("WAYLAND_SOCKET", &socket.as_raw_fd().to_string())] {
        command.args(["--setenv", name, value]);
    }
    command.args(["--", "/usr/bin/python3", "-I", "-c", PROGRAM]);
    command
}

struct Browser(Child);

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_place(folder: &Path, name: &str) -> PathBuf {
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ending = path.extension().map(|ending| format!(".{}", ending.to_string_lossy())).unwrap_or_default();
    (0_u32..).map(|number| if number == 0 { folder.join(format!("{stem}{ending}")) } else { folder.join(format!("{stem} ({number}){ending}")) }).find(|path| !path.exists()).unwrap_or_else(|| folder.join(name))
}

fn arrived(path: &str, arriving: &Path) -> io::Result<PathBuf> {
    let path = Path::new(path);
    if path.parent() != Some(arriving) || !std::fs::symlink_metadata(path)?.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_string_lossy();
    let place = free_place(&downloads()?, name.trim_start_matches('.'));
    if std::fs::rename(path, &place).is_err() {
        std::fs::copy(path, &place)?;
        std::fs::remove_file(path)?;
    }
    Ok(place)
}

pub(crate) fn serve(socket: OwnedFd, link: &Link, remember: &(dyn Fn(&Path) + Sync)) -> io::Result<()> {
    let profile = home()?;
    let arriving = private(profile.join("arriving"))?;
    rustix::io::fcntl_setfd(&socket, rustix::io::FdFlags::empty())?;
    let child = command(&socket, &profile, &arriving).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(if std::env::var_os("THREEDY_WEB_LOG").is_some() { Stdio::inherit() } else { Stdio::null() }).spawn()?;
    drop(socket);
    let mut browser = Browser(child);
    let (Some(mut input), Some(output)) = (browser.0.stdin.take(), browser.0.stdout.take()) else { return Err(io::ErrorKind::BrokenPipe.into()) };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for line in BufReader::new(output).lines().map_while(Result::ok).filter(|line| line.len() < LONGEST_LINE) {
                let told = match line.split_once('\t') {
                    Some((kind @ ("file" | "other"), path)) => match arrived(path, &arriving) {
                        Ok(place) => {
                            if kind == "file" {
                                remember(&place);
                            }
                            format!("{kind}\t{}", place.display())
                        }
                        Err(error) => format!("failed\t{error}"),
                    },
                    _ => line,
                };
                if std::env::var_os("THREEDY_WEB_LOG").is_some() {
                    eprintln!("web: {told}");
                }
                if link.send(&told, &[]).is_err() {
                    break;
                }
            }
            let _ = link.send(&"ended", &[]);
        });
        while let Ok(Some((words, _))) = link.receive::<String>() {
            if !is_command(&words) {
                continue;
            }
            if writeln!(input, "{words}").is_err() {
                break;
            }
        }
        let _ = browser.0.kill();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_secure_pages_are_opened() {
        assert!(is_page("https://makerworld.com/pt"));
        for address in ["http://makerworld.com", "file:///etc/passwd", "--help", "https://a b", "https://a\nb", ""] {
            assert!(!is_page(address), "{address}");
            assert!(!is_command(&format!("1 new {address}")) && !is_command(&format!("1 go {address}")), "{address}");
        }
        assert!(is_command("1 new https://makerworld.com/pt") && is_command("2 text new file:///a") && is_command("0 sleep"));
        assert!(!is_command("1 text a\n2 new file:///etc/passwd") && !is_command("new https://a"));
    }

    #[test]
    fn only_a_plain_file_from_the_own_folder_arrives() {
        let folder = std::env::temp_dir().join(format!("guard-arriving-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("made");
        std::os::unix::fs::symlink("/etc/passwd", folder.join("link.3mf")).expect("linked");
        for path in ["/etc/passwd".to_owned(), format!("{}/link.3mf", folder.display()), format!("{}/../x.3mf", folder.display()), format!("{}/missing.3mf", folder.display())] {
            assert!(arrived(&path, &folder).is_err(), "{path}");
        }
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let folder = std::env::temp_dir().join(format!("guard-free-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("made");
        assert_eq!(free_place(&folder, "a.3mf"), folder.join("a.3mf"));
        std::fs::write(folder.join("a.3mf"), "x").expect("written");
        assert_eq!(free_place(&folder, "a.3mf"), folder.join("a (1).3mf"));
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
