use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use slicer_engine::MODEL_SCOPE;
use slicer_guard::{NoLinks, OwnGroup};
use slicer_mcp::MakingStage;

use crate::computer::{Detail, is_nearly_full};
use crate::text::outside;
use crate::trouble::Trouble;

const TICK: Duration = Duration::from_millis(100);
const LOOK: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(30 * 60);
const LONGEST_LINE: u64 = 1 << 14;
const KEPT_LINES: usize = 30;
const LARGEST_SHAPE: u64 = 64 << 20;
const LARGEST_MODEL: u64 = 512 << 20;
const STAGES: &[u8] = b"--stages";
const DEVICES: [&str; 5] = ["/dev/nvidia0", "/dev/nvidiactl", "/dev/nvidia-modeset", "/dev/nvidia-uvm", "/dev/nvidia-uvm-tools"];
const GRAPHICS_FULL: [&str; 3] = ["OutOfDeviceMemory", "failed to allocate Vulkan", "ErrorOutOfHostMemory"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trellis {
    pub program: PathBuf,
    pub models: PathBuf,
}

pub enum Heard {
    Stage(MakingStage),
    Shape(File),
}

fn beside(program: &Path) -> Vec<PathBuf> {
    let Some(folder) = program.parent() else { return Vec::new() };
    folder.parent().map(|above| above.join("libexec/3dy")).into_iter().chain([folder.to_path_buf()]).collect()
}

impl Trellis {
    pub fn installed() -> Option<Self> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let mut folders = std::env::current_exe().map(|program| beside(&program)).unwrap_or_default();
        folders.extend(outside("places.folders").into_iter().map(|folder| home.join(folder)));
        Self::among(&folders)
    }

    pub fn inside(folder: &Path) -> Option<Self> {
        Self::among(&[folder.to_path_buf()])
    }

    pub fn among(folders: &[PathBuf]) -> Option<Self> {
        let found = |names: &str, is_it: fn(&Path) -> bool| -> Vec<PathBuf> {
            let places = folders.iter().flat_map(|folder| outside(names).into_iter().map(move |name| folder.join(name)));
            places.filter(|path| is_it(path)).filter_map(|path| path.canonicalize().ok()).collect()
        };
        let models = found("places.models", |path| path.join("shape_flow_512.gguf").is_file()).into_iter().next()?;
        let programs: Vec<Self> = found("places.programs", Path::is_file).into_iter().map(|program| Self { program, models: models.clone() }).collect();
        programs.iter().find(|own| own.shows_stages()).or(programs.first()).cloned()
    }

    fn shows_stages(&self) -> bool {
        fs::read(&self.program).is_ok_and(|bytes| bytes.windows(STAGES.len()).any(|part| part == STAGES))
    }

    fn command(&self, detail: Detail, folder: &Path, cache: &Path) -> Command {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let unit = format!("{MODEL_SCOPE}{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let mut command = Command::new("setpriv");
        command
            .args(["--pdeathsig", "KILL", "--", "systemd-run", "--user", "--scope", "--quiet", "--collect"])
            .arg(format!("--unit={unit}"))
            .arg(format!("--property=MemoryMax={}", detail.memory))
            .arg(format!("--property=MemorySwapMax={}", detail.memory / 8))
            .args(["--", "nice", "-n", "10", "bwrap", "--unshare-all", "--die-with-parent", "--new-session", "--clearenv"])
            .args(["--setenv", "HOME", "/work", "--setenv", "PATH", "/usr/bin", "--setenv", "LC_ALL", "C.UTF-8", "--setenv", "MESA_SHADER_CACHE_DIR", "/shaders"])
            .args(["--ro-bind", "/usr", "/usr", "--symlink", "usr/lib64", "/lib64", "--symlink", "usr/lib", "/lib", "--symlink", "usr/bin", "/bin"])
            .args(["--ro-bind-try", "/etc/ld.so.cache", "/etc/ld.so.cache", "--ro-bind-try", "/etc/vulkan", "/etc/vulkan", "--ro-bind", "/sys", "/sys"])
            .args(["--proc", "/proc", "--dev", "/dev", "--dev-bind-try", "/dev/dri", "/dev/dri", "--tmpfs", "/tmp"]);
        for device in DEVICES {
            command.args(["--dev-bind-try", device, device]);
        }
        let own = self.program.parent().unwrap_or(Path::new("/"));
        command.arg("--ro-bind").args([own, own]);
        command.arg("--ro-bind").arg(&self.models).arg("/models");
        command.arg("--bind").arg(cache).arg("/shaders");
        command.arg("--bind").arg(folder).args(["/work", "--chdir", "/work", "--"]);
        command.arg(&self.program).args(["-i", "/work/picture.png", "-o", "/work/model.glb", "-m", "/models", "--require-gpu"]);
        command.args(["--res", &detail.resolution.to_string(), "--faces", &detail.triangles.to_string(), "--seed", "1"]);
        if self.shows_stages() {
            command.args(["--stages", "/work/stages"]);
        }
        command
    }

    pub fn make(&self, detail: Detail, folder: &Path, cache: &Path, is_cancelled: &dyn Fn() -> bool, heard: &mut dyn FnMut(Heard)) -> Result<File, Trouble> {
        fs::create_dir_all(cache).map_err(|error| Trouble::Broken { details: error.to_string() })?;
        let mut command = self.command(detail, folder, cache);
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).own_group();
        let child = command.spawn().map_err(|error| Trouble::NoProtection { reason: error.to_string() })?;
        let mut running = Running(child);
        let (sender, lines) = channel();
        if let (Some(output), Some(errors)) = (running.0.stdout.take(), running.0.stderr.take()) {
            follow(output, sender.clone());
            follow(errors, sender);
        }
        let started = Instant::now();
        let mut looked = started;
        let mut log = Log::default();
        let status = loop {
            match lines.recv_timeout(TICK) {
                Ok(line) => log.hear(line, folder, heard),
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if is_cancelled() {
                return Err(Trouble::Cancelled);
            }
            if started.elapsed() > LONGEST {
                return Err(Trouble::TooSlow);
            }
            if looked.elapsed() > LOOK {
                looked = Instant::now();
                if is_nearly_full() {
                    return Err(Trouble::OutOfMemory);
                }
            }
            if let Some(status) = running.0.try_wait().map_err(|error| Trouble::Broken { details: error.to_string() })? {
                break status;
            }
        };
        log.finish(&lines, folder, heard);
        if status.success() {
            return own_file(&folder.join("model.glb"), LARGEST_MODEL).ok_or_else(|| Trouble::Broken { details: "there is no model".to_owned() });
        }
        let has_said = |words: &[&str]| log.kept.iter().any(|line| words.iter().any(|word| line.contains(word)));
        Err(if has_said(&GRAPHICS_FULL) {
            Trouble::OutOfGraphics
        } else if !log.has_begun {
            Trouble::NoProtection { reason: log.tail() }
        } else if was_killed(status) {
            Trouble::OutOfMemory
        } else {
            Trouble::Broken { details: log.tail() }
        })
    }
}

#[cfg(unix)]
fn was_killed(status: std::process::ExitStatus) -> bool {
    std::os::unix::process::ExitStatusExt::signal(&status) == Some(9) || status.code() == Some(137)
}

#[cfg(windows)]
fn was_killed(_: std::process::ExitStatus) -> bool {
    false
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(Some(_))) {
            return;
        }
        #[cfg(unix)]
        if let Some(group) = i32::try_from(self.0.id()).ok().and_then(rustix::process::Pid::from_raw) {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn follow(input: impl Read + Send + 'static, output: Sender<String>) {
    std::thread::spawn(move || {
        let mut input = BufReader::new(input);
        let mut line = Vec::new();
        loop {
            line.clear();
            match input.by_ref().take(LONGEST_LINE).read_until(b'\n', &mut line) {
                Ok(count) if count > 0 && output.send(String::from_utf8_lossy(&line).trim_end().to_owned()).is_ok() => {}
                _ => return,
            }
        }
    });
}

fn own_file(path: &Path, largest: u64) -> Option<File> {
    let file = File::options().read(true).no_links().open(path).ok()?;
    file.metadata().is_ok_and(|found| found.is_file() && found.len() <= largest).then_some(file)
}

fn stage(line: &str) -> Option<MakingStage> {
    let number = line.strip_prefix('[')?.split_once('/')?;
    if !number.1.starts_with(['6', '7']) || number.1.get(1..2) != Some("]") {
        return None;
    }
    match number.0 {
        "1" | "2" => Some(MakingStage::Looking),
        "3" => Some(MakingStage::Finding),
        "4" | "5" => Some(MakingStage::Smoothing),
        "6" | "7" => Some(MakingStage::Coloring),
        _ => None,
    }
}

#[derive(Default)]
struct Log {
    kept: VecDeque<String>,
    has_begun: bool,
    now: Option<MakingStage>,
}

impl Log {
    fn hear(&mut self, line: String, folder: &Path, heard: &mut dyn FnMut(Heard)) {
        if let Some(stage) = stage(&line) {
            self.has_begun = true;
            if self.now.replace(stage) != Some(stage) {
                heard(Heard::Stage(stage));
            }
        } else if let Some(rest) = line.strip_prefix("stage\t") {
            let name = match rest.split('\t').next() {
                Some("blocks") => "1-blocks.glb",
                Some("shape") => "2-shape.glb",
                _ => return,
            };
            if let Some(file) = own_file(&folder.join("stages").join(name), LARGEST_SHAPE) {
                heard(Heard::Shape(file));
            }
        } else if !line.trim().is_empty() {
            if self.kept.len() == KEPT_LINES {
                self.kept.pop_front();
            }
            self.kept.push_back(line);
        }
    }

    fn finish(&mut self, lines: &Receiver<String>, folder: &Path, heard: &mut dyn FnMut(Heard)) {
        while let Ok(line) = lines.recv_timeout(TICK) {
            self.hear(line, folder, heard);
        }
    }

    fn tail(&self) -> String {
        self.kept.iter().map(String::as_str).collect::<Vec<_>>().join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_own_program_is_looked_for_where_every_package_puts_it() {
        assert_eq!(beside(Path::new("/usr/bin/3dy"))[0], Path::new("/usr/libexec/3dy"));
        assert!(beside(Path::new("/app/libexec/3dy/3dy")).contains(&PathBuf::from("/app/libexec/3dy")));
    }

    #[test]
    fn a_program_that_shows_the_shape_uses_models_found_elsewhere() {
        let root = std::env::temp_dir().join(format!("3dy-places-{}", std::process::id()));
        let (old, own) = (root.join("old"), root.join("own"));
        fs::create_dir_all(old.join("models/q8")).expect("made");
        fs::create_dir_all(&own).expect("made");
        fs::write(old.join("models/q8/shape_flow_512.gguf"), "x").expect("written");
        fs::write(old.join("trellis-cli"), "plain").expect("written");
        let folders = [old.clone(), own.clone()];
        let real = |path: PathBuf| path.canonicalize().expect("there");
        assert_eq!(Trellis::among(&folders).map(|found| found.program), Some(real(old.join("trellis-cli"))));
        fs::write(own.join("trellis-cli"), "knows --stages").expect("written");
        let found = Trellis::among(&folders).expect("both");
        assert_eq!((found.program, found.models), (real(own.join("trellis-cli")), real(old.join("models/q8"))));
        assert_eq!(Trellis::among(&[own]), None);
        fs::remove_dir_all(root).expect("removed");
    }

    #[test]
    fn stages_are_read_from_the_lines_of_the_program() {
        let known = |line: &str| stage(line);
        assert_eq!(known("[1/6] preprocess a.png (BiRefNet bg removal, 512)"), Some(MakingStage::Looking));
        assert_eq!(known("[3/6] sparse-structure flow + decode"), Some(MakingStage::Finding));
        assert_eq!(known("[4/7] shape SLAT flow (512)"), Some(MakingStage::Smoothing));
        assert_eq!(known("[7/7] write model.glb"), Some(MakingStage::Coloring));
        for other in ["[stages] blocks took 0.004s", "      [flow] 12 steps", "[9/7] x", "[1/2] x", "[", "[1/", "[1/6é"] {
            assert_eq!(known(other), None, "{other}");
        }
    }

    #[test]
    fn only_plain_files_of_the_program_are_passed_on() {
        let folder = std::env::temp_dir().join(format!("3dy-made-{}", std::process::id()));
        fs::create_dir_all(folder.join("stages")).expect("made");
        fs::write(folder.join("secret"), "x").expect("written");
        fs::write(folder.join("stages/1-blocks.glb"), "blocks").expect("written");
        std::os::unix::fs::symlink(folder.join("secret"), folder.join("stages/2-shape.glb")).expect("linked");
        let (mut log, mut shapes) = (Log::default(), 0);
        for line in ["stage\tblocks\t1.0\t/etc/passwd", "stage\tshape\t2.0\tx", "stage\tother\t3.0\tx"] {
            log.hear(line.to_owned(), &folder, &mut |_| shapes += 1);
        }
        assert_eq!(shapes, 1);
        fs::remove_dir_all(folder).expect("removed");
    }
}
