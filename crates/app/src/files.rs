use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use slicer_mcp::{OpenError, SaveFailure, free_name};
use slicer_package::PackageError;
use slicer_threemf::SaveError;

use crate::text::{fill, text};

pub fn open_message(error: &OpenError, path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let key = match error {
        OpenError::Damaged(_) => "error.open_damaged",
        OpenError::TooLarge(_) => "error.open_too_large",
        OpenError::Empty => "error.open_empty",
        OpenError::NotAProject => "error.open_other",
        _ => "error.open",
    };
    fill(key, &[("name", &name)])
}

pub fn save_message(error: &SaveFailure) -> String {
    match error {
        SaveFailure::File(SaveError::TooManyFilaments { needed, limit }) => {
            fill("error.save_colors", &[("needed", &needed.to_string()), ("limit", &limit.to_string())])
        }
        SaveFailure::File(SaveError::Package(PackageError::Io(error))) => match error.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded | ErrorKind::FileTooLarge => text("error.save_full").to_owned(),
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => text("error.save_forbidden").to_owned(),
            _ => text("error.save").to_owned(),
        },
        SaveFailure::OpenInOtherTab => text("file.path_in_use").to_owned(),
        SaveFailure::NoSuchFolder => text("file.path_folder").to_owned(),
        _ => text("error.save").to_owned(),
    }
}

pub fn file_name(file: &slicer_mcp::Tab) -> String {
    let name = file.path.as_deref().and_then(Path::file_name);
    name.map_or_else(|| text("file.unnamed").to_owned(), |name| name.to_string_lossy().into_owned())
}

pub fn safe_path(file: &slicer_mcp::Tab) -> Option<PathBuf> {
    let path = file.path.as_ref()?;
    Some(if file.is_own_file() { path.clone() } else { free_name(path) })
}

pub fn with_extension(path: &str) -> PathBuf {
    if path.to_lowercase().ends_with(".3mf") { path.into() } else { format!("{path}.3mf").into() }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use slicer_mcp::open_project;

    use super::*;

    const DISK: &str = "SLICER_SMALL_DISK";

    fn entries(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(folder).expect("the folder").flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_full_disk_is_explained_and_the_old_file_stays() {
        let program = std::env::current_exe().expect("this test");
        let mut command = Command::new("bwrap");
        command.args(["--bind", "/", "/", "--dev-bind", "/dev", "/dev", "--size", "400000", "--tmpfs", "/mnt", "--setenv", DISK, "/mnt"]);
        command.arg(program).args(["--exact", "files::tests::on_the_small_disk", "--nocapture", "--include-ignored"]);
        let output = command.output().expect("bwrap is installed");
        let words = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success() && words.contains("1 passed"), "{words}");
    }

    #[test]
    #[ignore = "runs inside the small disk made by the test above"]
    fn on_the_small_disk() {
        let folder = PathBuf::from(std::env::var_os(DISK).expect("a small disk"));
        let path = folder.join("box.3mf");
        slicer_threemf::save(&crate::edits::tests::sample(), None, &|_| Vec::new(), &path).expect("fits while the disk is empty");
        let before = std::fs::read(&path).expect("saved");
        let mut opened = open_project(&path).expect("opens");
        let filler = folder.join("filler");
        while std::fs::OpenOptions::new().create(true).append(true).open(&filler).and_then(|mut file| std::io::Write::write_all(&mut file, &[7; 1024])).is_ok() {}
        let plate = opened.editor.document().plates[0].id.clone().into();
        let rename = slicer_editor::Command::RenamePlate { plate, label: "x".repeat(80) };
        opened.editor.run(slicer_editor::Batch::new(slicer_editor::Origin::Person, "test", vec![rename])).expect("renamed");
        for target in [&path, &folder.join("other.3mf")] {
            let project = |compatibility: &_| slicer_project::write(opened.editor.document(), compatibility, &opened.carried);
            let error = slicer_threemf::save(opened.editor.document(), opened.source.as_ref(), &project, target).expect_err("the disk is full");
            assert_eq!(save_message(&SaveFailure::File(error)), text("error.save_full"));
            assert_eq!(std::fs::read(&path).expect("still there"), before);
            assert_eq!(entries(&folder), ["box.3mf", "filler"]);
        }
        std::fs::remove_file(&filler).expect("freed");
        let project = |compatibility: &_| slicer_project::write(opened.editor.document(), compatibility, &opened.carried);
        slicer_threemf::save(opened.editor.document(), opened.source.as_ref(), &project, &path).expect("there is room again");
        assert_eq!(open_project(&path).expect("opens").editor.document().plates[0].label, "x".repeat(80));
    }
}
