use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use slicer_mcp::{
    Address, Alone, Bridge, Claim, Desk, Folders, Options, Outside, Patience, Prices, Server, Starter, Waiting, Workspace,
    Handed, claim, default_machines, hand_over,
};

const USAGE: &str = "usage:
  slicer-mcp mcp [--app PROGRAM] [--headless] [options]   connect Claude (stdio) to the slicer
  slicer-mcp serve [options] [FILE...]                    run the slicer without a window
  slicer-mcp open FILE...                                 open files in the running slicer
options:
  --runtime FOLDER   private folder for the socket
  --allow FOLDER     folder with projects (may be repeated)
  --as-window        serve: answer as if there were a window, for tests
  --state FOLDER     where unsaved work is kept
  --prices FILE      where filament prices are kept";

#[derive(Default)]
struct Given {
    app: Option<PathBuf>,
    is_headless: bool,
    is_window: bool,
    runtime: Option<PathBuf>,
    allowed: Vec<PathBuf>,
    prices: Option<PathBuf>,
    state: Option<PathBuf>,
    files: Vec<PathBuf>,
}

fn read(mut words: impl Iterator<Item = std::ffi::OsString>) -> Result<Given, String> {
    let mut given = Given::default();
    while let Some(word) = words.next() {
        let mut path = || words.next().map(PathBuf::from).ok_or_else(|| USAGE.to_owned());
        match word.to_str() {
            Some("--headless") => given.is_headless = true,
            Some("--as-window") => given.is_window = true,
            Some("--app") => given.app = Some(path()?),
            Some("--runtime") => given.runtime = Some(path()?),
            Some("--allow") => given.allowed.push(path()?),
            Some("--state") => given.state = Some(path()?),
            Some("--prices") => given.prices = Some(path()?),
            Some(option) if option.starts_with("--") => return Err(USAGE.to_owned()),
            _ => given.files.push(word.into()),
        }
    }
    Ok(given)
}

impl Given {
    fn address(&self) -> std::io::Result<Address> {
        self.runtime.as_deref().map_or_else(Address::standard, Address::inside)
    }

    fn workspace(&self) -> std::io::Result<Workspace> {
        let mut allowed = self.allowed.clone();
        if allowed.is_empty() {
            allowed.extend(std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Downloads")));
        }
        let prices = self.prices.clone().or_else(Prices::standard_path);
        let prices = prices.ok_or_else(|| std::io::Error::other("HOME is not set"))?;
        Workspace::new(Options {
            machines: default_machines(),
            prices,
            folders: Folders::new(allowed),
            outside: Outside::default(),
        })
    }

    fn starter(&self) -> Option<Starter> {
        if self.is_headless {
            let mut arguments: Vec<std::ffi::OsString> = vec!["serve".into(), "--headless".into()];
            let places = [("--runtime", &self.runtime), ("--state", &self.state), ("--prices", &self.prices)];
            let given = places.into_iter().filter_map(|(option, path)| Some((option, path.clone()?)));
            for (option, path) in given.chain(self.allowed.iter().map(|path| ("--allow", path.clone()))) {
                arguments.extend([option.into(), path.into()]);
            }
            return Some(Starter { program: std::env::current_exe().ok()?, arguments });
        }
        let program = self.app.clone().or_else(|| {
            let app = std::env::current_exe().ok()?.with_file_name("slicer");
            app.is_file().then_some(app)
        })?;
        Some(Starter { program, arguments: Vec::new() })
    }
}

fn run() -> Result<(), String> {
    let mut words = std::env::args_os().skip(1);
    let command = words.next().ok_or(USAGE)?;
    let given = read(words)?;
    let failed = |error: std::io::Error| error.to_string();
    match command.to_str() {
        Some("mcp") => {
            let bridge = Bridge { address: given.address().map_err(failed)?, starter: given.starter() };
            bridge.run(std::io::stdin(), std::io::stdout(), Waiting::default()).map_err(failed)
        }
        Some("open") => {
            match hand_over(&given.address().map_err(failed)?, &given.files, &[], None, false).map_err(failed)? {
                Handed::Shown { refused } if !refused.is_empty() => Err(refused.join("\n")),
                _ => Ok(()),
            }
        }
        Some("serve") => {
            let address = given.address().map_err(failed)?;
            let Claim::First(owner) = claim(&address).map_err(failed)? else {
                return hand_over(&address, &given.files, &[], None, false).map(drop).map_err(failed);
            };
            let (server, inbox) = Server::new(Arc::new(|| {}));
            let mut desk = Desk::new(given.workspace().map_err(failed)?, inbox, Patience::default());
            if let Some(state) = &given.state {
                desk.workspace_mut().keep_recovery(state.join("recovery")).map_err(failed)?;
                desk.workspace_mut().take_what_was_left(&state.join("left")).map_err(failed)?;
            }
            if given.is_window { desk.window_is_open() } else { desk.without_window() }
            given.files.iter().for_each(|file| desk.open(file.clone()));
            server.listen(owner).map_err(failed)?;
            loop {
                let is_wanted_elsewhere = match desk.serve_alone(given.is_headless.then_some(Duration::from_secs(20))) {
                    Alone::Idle => return Ok(()),
                    Alone::WindowWanted => desk.window_failed("this program has no window"),
                    Alone::Elsewhere => true,
                };
                let left = given.state.as_ref().map(|state| state.join("left"));
                if is_wanted_elsewhere && left.is_some_and(|left| desk.leave(&left).is_ok()) {
                    return Ok(());
                }
            }
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
