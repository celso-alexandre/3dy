use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock, PoisonError};

use slicer_model::{Document, ProfileUse};
use slicer_profiles::{Catalog, CatalogError, Library};

static IS_READY: AtomicBool = AtomicBool::new(false);
static CATALOG: OnceLock<Catalog> = OnceLock::new();
static LAST_PROBLEM: Mutex<Option<&CatalogError>> = Mutex::new(None);
static LIBRARY: LazyLock<Mutex<Library>> = LazyLock::new(|| {
    let library = Library::installed();
    Mutex::new(match printer_catalog() {
        Ok(catalog) => library.with_catalog(catalog),
        Err(_) => library,
    })
});

pub fn printer_catalog() -> Result<&'static Catalog, &'static CatalogError> {
    let mut last = LAST_PROBLEM.lock().unwrap_or_else(PoisonError::into_inner);
    let found = match CATALOG.get() {
        Some(catalog) => Ok(catalog),
        None => match Catalog::installed() {
            Ok(catalog) => Ok(CATALOG.get_or_init(|| catalog)),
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
