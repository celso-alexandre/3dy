use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};

use slicer_model::{Document, ProfileUse};
use slicer_profiles::{Catalog, CatalogError, Choice, Library};

static IS_READY: AtomicBool = AtomicBool::new(false);
static CATALOG: RwLock<Option<&'static Catalog>> = RwLock::new(None);
static LAST_PROBLEM: Mutex<Option<&CatalogError>> = Mutex::new(None);
static LIBRARY: LazyLock<Mutex<Library>> = LazyLock::new(|| {
    let library = Library::installed();
    Mutex::new(match printer_catalog() {
        Ok(catalog) => library.with_catalog(catalog),
        Err(_) => library,
    })
});

fn keep(catalog: Catalog) -> &'static Catalog {
    let catalog: &'static Catalog = Box::leak(Box::new(catalog));
    *CATALOG.write().unwrap_or_else(PoisonError::into_inner) = Some(catalog);
    catalog
}

fn with_mine(mut catalog: Catalog) -> Catalog {
    let chosen: Vec<Choice> = crate::mine::mine().iter().filter_map(crate::mine::Mine::choice).collect();
    if !chosen.is_empty() {
        for (choice, problem) in catalog.add_installed(&chosen) {
            eprintln!("{} has no settings: {problem}", choice.model);
        }
    }
    catalog
}

pub fn forget_catalog() {
    *CATALOG.write().unwrap_or_else(PoisonError::into_inner) = None;
}

pub fn follow_mine() -> Result<&'static Catalog, &'static CatalogError> {
    let catalog = printer_catalog()?;
    let is_known = |own: &crate::mine::Mine| catalog.target(&own.id()).is_some();
    if crate::mine::mine().iter().all(is_known) { Ok(catalog) } else { Ok(keep(with_mine(catalog.clone()))) }
}

pub fn printer_catalog() -> Result<&'static Catalog, &'static CatalogError> {
    let mut last = LAST_PROBLEM.lock().unwrap_or_else(PoisonError::into_inner);
    let current = *CATALOG.read().unwrap_or_else(PoisonError::into_inner);
    let found = match current {
        Some(catalog) => Ok(catalog),
        None => match Catalog::installed() {
            Ok(catalog) => Ok(keep(with_mine(catalog))),
            Err(problem) => Err(match *last {
                Some(known) if known.to_string() == problem.to_string() => known,
                _ => last.insert(Box::leak(Box::new(problem))),
            }),
        },
    };
    IS_READY.store(true, Ordering::Relaxed);
    found
}

pub(crate) fn is_ready() -> bool {
    IS_READY.load(Ordering::Relaxed)
}

fn has_missing_originals(document: &Document) -> bool {
    let is_missing = |used: &ProfileUse| {
        let known = document.profiles.get(&used.profile);
        known.is_some_and(|profile| used.changes.keys().any(|key| !profile.values.contains_key(key)))
    };
    let mut plates = document.plates.iter().chain(&document.detached);
    let mut shelf = document.shelf.iter();
    plates.any(|plate| {
        let settings = &plate.settings;
        is_missing(&settings.printer)
            || is_missing(&settings.process)
            || settings.palette.iter().any(|slot| is_missing(&slot.filament))
    }) || shelf.any(|slot| is_missing(&slot.filament))
}

pub fn prepare_profiles() {
    drop(LIBRARY.lock());
}

pub(crate) fn complete(document: Document) -> Document {
    if !has_missing_originals(&document) {
        return document;
    }
    let library = LIBRARY.lock().unwrap_or_else(PoisonError::into_inner);
    if library.is_empty() {
        return document;
    }
    library.complete(&document).apply(document)
}
