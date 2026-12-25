mod checks;
mod container;
mod digest;
mod document;
mod edits;
mod generate;
mod harness;
mod language;
mod leaves;
mod library;
mod mutate;
mod random;
mod reader;
mod scan;
mod three_plates;
mod units;
mod view;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use harness::{Job, Source};

const HELP: &str = "slicer-corpus: independent checks of the slicer libraries

  check <all|name[,name...]> [options]   run checks; repeat the command to continue
  summary [--build ID] [--examples N]    counts by failure kind and authoring app
  generate FOLDER [--mixtures N]         write the synthetic files
  facts FILE...                          what the independent reader sees
  opened FILE...                         what the library sees, in the same form
  three-plates BASE FOLDER               three plates with their own colors and settings, plus resave.sh for Orca and Bambu
  edit NAME INPUT OUTPUT [--plate N]     save one of the edits of the checks
  compare FIRST SECOND                   what changed between two files
  damage KIND:SEED BASE OUTPUT           write one damaged file of the hostile check
  language FOLDER                        find Portuguese words in code
  hostile [--cases N] [--sample N] [options]
                                         damaged files; with a list, N cases on each of a sample of real files
  list                                   names of the checks and rules

options:
  --list FILE       size, tab, path per line; without it only synthetic files are used
  --synthetic       add the synthetic files to the list
  --only HASH[,..]  only these files
  --shard I/N       only this share of the files
  --smallest        start with the small files
  --budget SECONDS  stop starting new files after this time (55)
  --workers N       parallel processes (6)
  --memory GB       memory shared by all processes (6)
  --nice N          priority of the processes, 19 is the lowest (10)
  --patience N      multiply the time limits, for a busy machine (1)
  --restart         forget the results of this build
";

struct Options {
    words: Vec<String>,
    values: Vec<(String, String)>,
    switches: Vec<String>,
}

impl Options {
    fn parse(arguments: impl Iterator<Item = String>) -> Self {
        let mut options = Self { words: Vec::new(), values: Vec::new(), switches: Vec::new() };
        let mut arguments = arguments.peekable();
        while let Some(argument) = arguments.next() {
            match argument.strip_prefix("--") {
                Some(name @ ("synthetic" | "smallest" | "restart")) => options.switches.push(name.to_owned()),
                Some(name) => options.values.push((name.to_owned(), arguments.next().unwrap_or_default())),
                None => options.words.push(argument),
            }
        }
        options
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.values.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
    }

    fn number(&self, name: &str, default: usize) -> usize {
        self.value(name).and_then(|value| value.parse().ok()).unwrap_or(default)
    }

    fn switch(&self, name: &str) -> bool {
        self.switches.iter().any(|known| known == name)
    }
}

fn synthetic(folder: &Path, mixtures: usize) -> Result<Vec<Source>, String> {
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let scenes = generate::RECIPES
        .iter()
        .filter_map(|recipe| Some(((*recipe).to_owned(), generate::build(recipe)?)))
        .chain((0..mixtures as u64).map(|seed| (format!("mixture-{seed}"), generate::mixture(seed))));
    let mut sources = Vec::new();
    for (name, scene) in scenes {
        let path = folder.join(format!("{name}.3mf"));
        let bytes = scene.file();
        if std::fs::read(&path).ok().as_deref() != Some(&bytes) {
            std::fs::write(&path, &bytes).map_err(|error| error.to_string())?;
        }
        sources.push(Source { file: format!("synthetic:{name}"), path, weight: 4 << 20 });
    }
    Ok(sources)
}

fn sources(options: &Options) -> Result<Vec<Source>, String> {
    let mut sources = match options.value("list") {
        Some(list) => harness::catalog(Path::new(list))?,
        None => Vec::new(),
    };
    if sources.is_empty() || options.switch("synthetic") {
        sources.extend(synthetic(&harness::cache().join("synthetic"), options.number("mixtures", 40))?);
    }
    if let Some(only) = options.value("only") {
        sources.retain(|source| only.split(',').any(|only| source.file.starts_with(only)));
    }
    if let Some((shard, count)) = options.value("shard").and_then(|shard| shard.split_once('/')) {
        let (shard, count): (usize, usize) = (shard.parse().map_err(|_| "bad shard")?, count.parse().map_err(|_| "bad shard")?);
        sources = sources.into_iter().enumerate().filter(|(index, _)| index % count.max(1) == shard % count.max(1)).map(|(_, source)| source).collect();
    }
    if options.switch("smallest") {
        sources.sort_by_key(|source| source.weight);
    }
    Ok(sources)
}

fn check(options: &Options) -> Result<ExitCode, String> {
    let wanted = options.words.get(1).map_or("all", String::as_str);
    let wanted: Vec<&str> = wanted.split(',').flat_map(|name| checks::RULES.iter().find(|(rule, _)| *rule == name).map_or_else(|| vec![name], |(_, checks)| checks.to_vec())).collect();
    let wanted = wanted.join(",");
    let checks: Vec<String> = if wanted == "all" { checks::CHECKS.iter().map(|check| (*check).to_owned()).collect() } else { wanted.split(',').map(str::to_owned).collect() };
    if let Some(unknown) = checks.iter().find(|check| !checks::CHECKS.contains(&check.as_str())) {
        return Err(format!("unknown check {unknown}; try: {}", checks::CHECKS.join(", ")));
    }
    let sources = sources(options)?;
    let jobs = sources
        .into_iter()
        .map(|source| Job {
            memory: (3 << 29) + 12 * source.weight,
            reserve: (150 << 20) + 6 * source.weight,
            seconds: 60 + source.weight / (4 << 20),
            arguments: vec![source.path.to_string_lossy().into_owned()],
            checks: checks.clone(),
            file: source.file,
        })
        .collect();
    finish(jobs, options)
}

fn finish(mut jobs: Vec<Job>, options: &Options) -> Result<ExitCode, String> {
    jobs.iter_mut().for_each(|job| job.seconds *= options.number("patience", 1).max(1) as u64);
    let settings = harness::Settings {
        budget: Duration::from_secs(options.number("budget", 55) as u64),
        workers: options.number("workers", 6).clamp(1, 16),
        restart: options.switch("restart"),
        memory: (options.number("memory", 6) as u64) << 30,
        niceness: options.number("nice", 10),
    };
    let progress = harness::run(jobs, &settings)?;
    print!("{}", harness::summary(&harness::results(&harness::build()), 2));
    println!("build {}: {} files done now, {} problems now, {} files left", harness::build(), progress.finished, progress.failed, progress.left);
    Ok(if progress.failed == 0 { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

const HOSTILE_BASES: [&str; 12] =
    ["painted", "seven-plates", "unknown-markup", "layer-ranges", "layer-changes", "nested", "odd-markup", "sliced", "other-paint", "object-on-two-plates", "part-kinds", "anycubic"];

fn hostile(options: &Options) -> Result<ExitCode, String> {
    let mut sources = sources(options)?;
    let real = options.value("list").is_some();
    if !real && options.value("only").is_none() {
        sources.retain(|source| HOSTILE_BASES.iter().any(|base| source.file == format!("synthetic:{base}")));
        let folder = harness::cache().join("synthetic");
        for base in ["painted", "seven-plates", "object-on-two-plates", "layer-ranges"] {
            let path = folder.join(format!("ours-{base}.3mf"));
            let opened = library::open(&folder.join(format!("{base}.3mf")));
            if opened.and_then(|opened| library::save(&opened.document, &opened, &path)).is_ok() {
                sources.push(Source { file: format!("synthetic:ours-{base}"), path, weight: 4 << 20 });
            }
        }
    }
    let sample = options.number("sample", sources.len()).max(1);
    let step = sources.len().div_ceil(sample).max(1);
    let sources: Vec<Source> = sources.into_iter().step_by(step).collect();
    let cases = options.number("cases", 40);
    let only = options.value("kind");
    let kinds: Vec<&str> = mutate::MUTATIONS.into_iter().filter(|kind| only.is_none_or(|only| only == *kind)).collect();
    let job = |source: &Source, checks: Vec<String>| Job {
        file: source.file.clone(),
        arguments: vec![source.path.to_string_lossy().into_owned()],
        checks,
        memory: (2 << 30) + if real { 12 * source.weight } else { 0 },
        reserve: (400 << 20) + if real { 6 * source.weight } else { 0 },
        seconds: 40 + if real { source.weight / (2 << 20) } else { 0 },
    };
    let mut jobs = Vec::new();
    if real {
        for (index, source) in sources.iter().enumerate() {
            let checks = (0..cases).map(|case| format!("hostile/{}:{}", kinds[(index * cases + case) % kinds.len()], index)).collect();
            jobs.push(job(source, checks));
        }
    } else {
        for batch in 0..cases.div_ceil(10) {
            for source in &sources {
                for kind in &kinds {
                    jobs.push(job(source, (batch * 10..cases.min(batch * 10 + 10)).map(|seed| format!("hostile/{kind}:{seed}")).collect()));
                }
            }
        }
    }
    finish(jobs, options)
}

fn run() -> Result<ExitCode, String> {
    let options = Options::parse(std::env::args().skip(1));
    let word = |index: usize| options.words.get(index).map(String::as_str);
    match word(0) {
        Some("check") => return check(&options),
        Some("hostile") => return hostile(&options),
        Some("worker") => {
            let folder = std::env::var_os("SLICER_CORPUS_FOLDER").map_or_else(harness::work_folder, PathBuf::from);
            checks::worker(word(1).unwrap_or(""), Path::new(word(2).unwrap_or("")), &folder);
        }
        Some("summary") => {
            let build = options.value("build").map_or_else(harness::build, str::to_owned);
            print!("{}", harness::summary(&harness::results(&build), options.number("examples", 3)));
        }
        Some("generate") => {
            let folder = word(1).ok_or("a folder is needed")?;
            println!("{} files", synthetic(Path::new(folder), options.number("mixtures", 40))?.len());
        }
        Some("facts") => {
            for path in &options.words[1..] {
                println!("{path}\n{:#?}", view::View::of(&reader::Facts::read(Path::new(path))?));
            }
        }
        Some("opened") => {
            for path in &options.words[1..] {
                println!("{path}\n{:#?}", document::Reader::default().view(&library::open(Path::new(path))?.document));
            }
        }
        Some("three-plates") => {
            let base = word(1).ok_or("a base file is needed")?;
            println!("{}", three_plates::create(Path::new(base), Path::new(word(2).ok_or("a folder is needed")?))?.display());
        }
        Some("edit") => {
            let path = Path::new(word(2).ok_or("an input file is needed")?);
            let opened = library::open(path)?;
            match edits::attempt(word(1).unwrap_or(""), opened.document.clone(), options.number("plate", path.as_os_str().len()))? {
                edits::Attempt::Done(edited) => library::save(edited.editor.document(), &opened, Path::new(word(3).ok_or("an output file is needed")?))?,
                edits::Attempt::NotPossible(reason) => println!("not possible: {reason}"),
            }
        }
        Some("compare") => {
            let same = three_plates::compare(Path::new(word(1).ok_or("two files are needed")?), Path::new(word(2).ok_or("two files are needed")?))?;
            return Ok(if same { ExitCode::SUCCESS } else { ExitCode::from(1) });
        }
        Some("damage") => {
            let (kind, seed) = word(1).and_then(|case| case.split_once(':')).ok_or("KIND:SEED is needed")?;
            let bytes = std::fs::read(word(2).ok_or("a base file is needed")?).map_err(|error| error.to_string())?;
            let (contents, _) = container::Container::read(bytes)?.contents()?;
            let damaged = mutate::apply(kind, contents.into_iter().collect(), seed.parse().map_err(|_| "bad seed")?);
            std::fs::write(word(3).ok_or("an output file is needed")?, damaged).map_err(|error| error.to_string())?;
        }
        Some("language") => {
            let problems = language::check(Path::new(word(1).unwrap_or("crates")));
            problems.iter().for_each(|problem| println!("{problem}"));
            return Ok(if problems.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(1) });
        }
        Some("list") => {
            checks::CHECKS.iter().for_each(|check| println!("{check}"));
            checks::RULES.iter().for_each(|(rule, checks)| println!("{rule} = {}", checks.join(" + ")));
        }
        _ => print!("{HELP}"),
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    run().unwrap_or_else(|error| {
        eprintln!("{error}");
        ExitCode::from(2)
    })
}
