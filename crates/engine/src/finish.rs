use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;

use serde_json::{Map, Value};
use slicer_package::{Package, PackageError};

use crate::digest::{Md5, base64};
use crate::gcode::Sliced;
use crate::picture::{self, Pictures};
use crate::prepare::{Family, Job};
use crate::problem::{Problem, disk};

pub const GCODE: &str = "plate_1.gcode";
pub const PACKAGE: &str = "plate.gcode.3mf";
pub const INPUT: &str = "plate.3mf";
const PROJECT: &str = "Metadata/project_settings.config";
const PLATE_GCODE: &str = "Metadata/plate_1.gcode";
const PLATE_CHECKSUM: &str = "Metadata/plate_1.gcode.md5";
const SLICE_INFORMATION: &str = "Metadata/slice_info.config";
const CONFIG: &str = "Metadata/model_settings.config";
const CONTENT_TYPES: &str = "[Content_Types].xml";
const PLATE_PICTURE: &str = "Metadata/plate_1.png";
const SMALL_PICTURE: &str = "Metadata/plate_1_small.png";
const FLAT_PICTURE: &str = "Metadata/plate_no_light_1.png";
const TOP_PICTURE: &str = "Metadata/top_1.png";
const PICK_PICTURE: &str = "Metadata/pick_1.png";
const THUMBNAIL_LINE: usize = 78;
const RELATIONS: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n",
    " <Relationship Target=\"/3D/3dmodel.model\" Id=\"rel-1\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/>\n",
    " <Relationship Target=\"/Metadata/plate_1.png\" Id=\"rel-2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail\"/>\n",
    " <Relationship Target=\"/Metadata/plate_1.png\" Id=\"rel-4\" Type=\"http://schemas.bambulab.com/package/2021/cover-thumbnail-middle\"/>\n",
    " <Relationship Target=\"/Metadata/plate_1_small.png\" Id=\"rel-5\" Type=\"http://schemas.bambulab.com/package/2021/cover-thumbnail-small\"/>\n",
    "</Relationships>",
);

pub struct Finish<'a> {
    pub job: &'a Job,
    pub sliced: &'a Sliced,
    pub pictures: &'a Pictures,
}

struct Drawn {
    plate: Vec<u8>,
    without_light: Vec<u8>,
    small: Vec<u8>,
    screen: Vec<u8>,
    top: Vec<u8>,
}

fn bad(error: PackageError) -> Problem {
    Problem::BadResult { reason: format!("sliced 3mf: {error}") }
}

fn text(package: &Package, entry: &str) -> Result<String, Problem> {
    let bytes = package.bytes(entry).map_err(bad)?;
    String::from_utf8(bytes).map_err(|_| Problem::BadResult { reason: format!("{entry} is not text") })
}

impl Finish<'_> {
    fn is_kobra_x(&self) -> bool {
        self.job.machine.printer_model.contains("Kobra X")
    }

    fn draw(&self) -> Result<Drawn, Problem> {
        let colors: Vec<_> = self.job.tools.iter().map(|tool| tool.color).collect();
        let or_draw = |given: &Option<Vec<u8>>, size: usize, has_light: bool| match given {
            Some(bytes) if picture::is_picture(bytes) => Ok(bytes.clone()),
            _ => picture::from_above(self.sliced, &colors, self.job.machine.bed, size, has_light),
        };
        let Pictures { plate, without_light, small, screen, top } = self.pictures;
        Ok(Drawn {
            plate: or_draw(plate, picture::LARGE, true)?,
            without_light: or_draw(without_light, picture::LARGE, false)?,
            small: or_draw(small, picture::SMALL, true)?,
            screen: or_draw(screen, picture::SCREEN, true)?,
            top: or_draw(top, picture::LARGE, true)?,
        })
    }

    pub fn run(&self, raw: &Path, package: Option<&Path>, folder: &Path) -> Result<(), Problem> {
        let drawn = self.draw()?;
        let gcode = folder.join(GCODE);
        match self.job.family {
            Family::Anycubic => {
                let wide = if self.is_kobra_x() { None } else { Some(picture::wide(&drawn.screen)?) };
                with_thumbnails(raw, &gcode, &drawn, wide.as_deref()).map_err(disk)?;
            }
            Family::Bambu => drop(std::fs::copy(raw, &gcode).map_err(disk)?),
        }
        let package = package.ok_or_else(|| Problem::BadResult { reason: "the engine did not write a 3mf".into() })?;
        self.package(package, folder, &drawn)
    }

    fn package(&self, raw: &Path, folder: &Path, drawn: &Drawn) -> Result<(), Problem> {
        let mut package = Package::read(raw).map_err(bad)?;
        let auxiliary: Vec<String> =
            package.entries().filter(|entry| entry.starts_with("Auxiliaries/")).map(str::to_owned).collect();
        auxiliary.iter().for_each(|entry| package.remove(entry));

        let gcode = std::fs::read(folder.join(GCODE)).map_err(disk)?;
        let mut checksum = Md5::new();
        checksum.update(&gcode);
        package.set(PLATE_CHECKSUM, checksum.finish().into_bytes());
        package.set(PLATE_GCODE, gcode);

        let information = self.information(&text(&package, SLICE_INFORMATION)?);
        let identifiers = identifiers(&information);
        let identifier = |object: u16| {
            let object = self.sliced.objects.get(usize::from(object))?;
            object.label.or_else(|| identifiers.iter().find(|(_, name)| *name == object.name).map(|(number, _)| *number))
        };
        let pick = picture::identifiers(self.sliced, &identifier, self.job.machine.bed)?;
        package.set(SLICE_INFORMATION, information.into_bytes());
        for (entry, bytes) in [
            (PLATE_PICTURE, &drawn.plate),
            (SMALL_PICTURE, &drawn.small),
            (FLAT_PICTURE, &drawn.without_light),
            (TOP_PICTURE, &drawn.top),
            (PICK_PICTURE, &pick),
        ] {
            package.set(entry, bytes.clone());
        }
        package.set("_rels/.rels", RELATIONS.as_bytes().to_vec());

        let mut types = text(&package, CONTENT_TYPES)?;
        for (extension, kind) in [("png", "image/png"), ("gcode", "text/x.gcode")] {
            if !types.contains(&format!("Extension=\"{extension}\""))
                && let Some(end) = types.rfind("</Types>")
            {
                types.insert_str(end, &format!(" <Default Extension=\"{extension}\" ContentType=\"{kind}\"/>\n"));
            }
        }
        package.set(CONTENT_TYPES, types.into_bytes());
        let settings = self.with_known_names(&text(&package, PROJECT)?)?;
        package.set(PROJECT, settings);
        let config = with_files(&text(&package, CONFIG)?);
        package.set(CONFIG, config.into_bytes());
        package.write(&folder.join(PACKAGE)).map_err(bad)
    }

    fn with_known_names(&self, settings: &str) -> Result<Vec<u8>, Problem> {
        let wrong = |error: serde_json::Error| Problem::BadResult { reason: format!("settings: {error}") };
        let mut settings: Map<String, Value> = serde_json::from_str(settings).map_err(wrong)?;
        let names = &self.job.known_names;
        settings.insert("filament_settings_id".into(), names.filaments.clone().into());
        settings.insert("printer_settings_id".into(), names.printer.clone().into());
        serde_json::to_vec_pretty(&settings).map_err(wrong)
    }

    fn information(&self, text: &str) -> String {
        let model = match self.job.family {
            Family::Anycubic => self.job.model_code.as_deref().unwrap_or("Anycubic Kobra X"),
            Family::Bambu => self.job.model_code.as_deref().unwrap_or("N1"),
        };
        let is_model = |line: &str| line.contains("key=\"printer_model_id\"");
        let named = |line: &str| if is_model(line) { with_attribute(line, "value", model) } else { line.to_owned() };
        text.split_inclusive('\n').map(named).collect()
    }
}

fn with_thumbnails(raw: &Path, path: &Path, drawn: &Drawn, wide: Option<&[u8]>) -> io::Result<()> {
    let mut input = BufReader::with_capacity(1 << 20, File::open(raw)?);
    let mut output = BufWriter::with_capacity(1 << 20, File::create(path)?);
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        output.write_all(&line)?;
        if line.trim_ascii() == b"; THUMBNAIL_BLOCK_START" {
            break;
        }
        if line.trim_ascii() == b"; HEADER_BLOCK_END" {
            writeln!(output, "\n; THUMBNAIL_BLOCK_START")?;
            if let Some(wide) = wide {
                thumbnail(&mut output, wide, picture::WIDE, "")?;
            } else {
                thumbnail(&mut output, &drawn.screen, [picture::SCREEN; 2], "")?;
                thumbnail(&mut output, &drawn.plate, [picture::LARGE; 2], " top")?;
            }
            writeln!(output, "; THUMBNAIL_BLOCK_END")?;
            break;
        }
    }
    io::copy(&mut input, &mut output)?;
    output.flush()
}

fn thumbnail(output: &mut impl Write, picture: &[u8], [width, height]: [usize; 2], ending: &str) -> io::Result<()> {
    let text = base64(picture);
    writeln!(output, "; thumbnail begin {width}x{height} {}{ending}", text.len())?;
    for line in text.as_bytes().chunks(THUMBNAIL_LINE) {
        output.write_all(b"; ")?;
        output.write_all(line)?;
        output.write_all(b"\n")?;
    }
    writeln!(output, "; thumbnail end\n")
}

fn attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let start = line.find(&format!(" {name}=\""))? + name.len() + 3;
    line[start..].split('"').next()
}

fn with_attribute(line: &str, name: &str, value: &str) -> String {
    let Some(old) = attribute(line, name) else { return line.to_owned() };
    line.replacen(&format!(" {name}=\"{old}\""), &format!(" {name}=\"{}\"", escape(value)), 1)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn identifiers(information: &str) -> Vec<(u32, String)> {
    let objects = information.lines().filter(|line| line.trim_start().starts_with("<object "));
    objects.filter_map(|line| Some((attribute(line, "identify_id")?.parse().ok()?, unescape(attribute(line, "name")?)))).collect()
}

fn with_files(config: &str) -> String {
    let wanted = [
        ("gcode_file", PLATE_GCODE),
        ("thumbnail_file", PLATE_PICTURE),
        ("thumbnail_no_light_file", FLAT_PICTURE),
        ("top_file", TOP_PICTURE),
        ("pick_file", PICK_PICTURE),
    ];
    let Some(start) = config.find("<plate>") else { return config.to_owned() };
    let Some(end) = config[start..].find("</plate>").map(|length| start + length) else { return config.to_owned() };
    let is_replaced = |line: &&str| wanted.iter().any(|(key, _)| line.contains(&format!("key=\"{key}\"")));
    let mut plate: String = config[start..end].split_inclusive('\n').filter(|line| !is_replaced(line)).collect();
    let at = plate.find("<model_instance>").unwrap_or(plate.len());
    let at = plate[..at].trim_end().len();
    let added: String =
        wanted.iter().map(|(key, value)| format!("\n    <metadata key=\"{key}\" value=\"{value}\"/>")).collect();
    plate.insert_str(at, &added);
    [&config[..start], &plate, &config[end..]].concat()
}

pub fn write_labelled(package: &Path, label: &str, path: &Path) -> Result<(), Problem> {
    let mut package = Package::read(package).map_err(bad)?;
    let config = text(&package, CONFIG)?;
    let is_name = |line: &str| line.contains("key=\"plater_name\"");
    let named: String = config
        .split_inclusive('\n')
        .filter(|line| !line.trim_start().starts_with("<assemble_item "))
        .map(|line| if is_name(line) { with_attribute(line, "value", label) } else { line.to_owned() })
        .collect();
    package.set(CONFIG, named.into_bytes());
    package.write(path).map_err(|error| Problem::Disk { reason: error.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_are_replaced_whole_and_escaped() {
        let line = "  <filament id=\"1\" used_m=\"2.60\" used_g=\"7.76\"/>\n";
        assert_eq!(with_attribute(line, "used_g", "9<"), "  <filament id=\"1\" used_m=\"2.60\" used_g=\"9&lt;\"/>\n");
        assert_eq!(attribute(line, "id"), Some("1"));
    }

    #[test]
    fn a_package_without_its_meshes_names_no_assembled_piece() {
        let folder = std::env::temp_dir().join(format!("slicer-labelled-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("folder");
        let (from, to) = (folder.join("from.3mf"), folder.join("to.3mf"));
        let mut package = Package::new();
        let config = "<config>\n  <plate>\n    <metadata key=\"plater_name\" value=\"\"/>\n  </plate>\n  <assemble>\n   <assemble_item object_id=\"6\" instance_id=\"0\" />\n  </assemble>\n</config>\n";
        package.set(CONFIG, config.as_bytes().to_vec());
        package.write(&from).expect("written");
        write_labelled(&from, "A & B", &to).expect("labelled");
        let config = text(&Package::read(&to).expect("read"), CONFIG).expect("text");
        std::fs::remove_dir_all(folder).expect("removed");
        assert!(!config.contains("assemble_item") && config.contains("</assemble>") && config.contains("value=\"A &amp; B\""), "{config}");
    }

    #[test]
    fn a_plate_points_to_every_file_once() {
        let config = "<config>\n  <plate>\n    <metadata key=\"plater_id\" value=\"1\"/>\n    <metadata key=\"gcode_file\" value=\"\"/>\n    <model_instance>\n    </model_instance>\n  </plate>\n</config>\n";
        let new = with_files(config);
        for key in ["gcode_file", "thumbnail_file", "top_file", "pick_file", "plater_id"] {
            assert_eq!(new.matches(&format!("key=\"{key}\"")).count(), 1, "{new}");
        }
        assert!(new.find("pick_file") < new.find("<model_instance>") && new.ends_with("</plate>\n</config>\n"));
    }
}
