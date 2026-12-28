use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::Path;

use md5::Md5;
use serde_json::Value;
use sha2::{Digest, Sha256};
use slicer_engine::{Family, Slice};
use slicer_package::Package;

use crate::job;
use crate::model::{Kind, Load, Model, Wanted};
use crate::tls::hexadecimal;

const GCODE: &str = "Metadata/plate_1.gcode";
const CHECKSUM: &str = "Metadata/plate_1.gcode.md5";
const SETTINGS: &str = "Metadata/project_settings.config";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotApproved {
    StopsPrinting(String),
    Check(String),
    OtherPrinter,
    Changed,
    Disk,
}

#[derive(Debug)]
pub struct Approved {
    pub load: Load,
    pub file: File,
}

fn tools_in(gcode: &[u8]) -> Vec<u8> {
    let mut tools: Vec<u8> = Vec::new();
    for line in BufReader::new(gcode).split(b'\n').map_while(Result::ok) {
        let line = line.trim_ascii();
        let word = line.split(|byte| matches!(byte, b' ' | b';' | b'\t')).next().unwrap_or_default();
        let number = word.strip_prefix(b"T").and_then(|number| std::str::from_utf8(number).ok()?.parse::<u8>().ok());
        if let Some(number) = number.filter(|number| *number < 64 && !tools.contains(number)) {
            tools.push(number);
        }
    }
    tools.sort_unstable();
    tools
}

fn bed_type(package: &Package) -> Option<String> {
    let settings: Value = serde_json::from_slice(&package.bytes(SETTINGS).ok()?).ok()?;
    let value = settings.get("curr_bed_type")?;
    value.as_str().or_else(|| value.as_array()?.first()?.as_str()).map(str::to_owned)
}

impl Approved {
    pub fn of(slice: &Slice, model: Model, folder: &Path) -> Result<Self, NotApproved> {
        if let Some(finding) = slice.report.findings.iter().find(|finding| finding.stops_printing()) {
            return Err(NotApproved::StopsPrinting(finding.key().to_owned()));
        }
        let family = if model == Model::A1Mini { Family::Bambu } else { Family::Anycubic };
        if slice.report.family != family {
            return Err(NotApproved::OtherPrinter);
        }
        let job = job::new_job().map_err(|_| NotApproved::Disk)?;
        let path = folder.join(format!("{job}.gcode.3mf"));
        let result = Self::made(slice, model, &path, job);
        let _ = std::fs::remove_file(&path);
        result
    }

    fn made(slice: &Slice, model: Model, path: &Path, job: String) -> Result<Self, NotApproved> {
        let disk = |_: std::io::Error| NotApproved::Disk;
        slice.export_package(path).map_err(|problem| NotApproved::Check(problem.key().to_owned()))?;
        let read = |path: &Path| Package::read(path).map_err(|_| NotApproved::Changed);
        let (checked, exported) = (read(&slice.package)?, read(path)?);
        let gcode = |package: &Package| package.bytes(GCODE).map_err(|_| NotApproved::Changed);
        let code = gcode(&exported)?;
        if Sha256::digest(&code) != Sha256::digest(gcode(&checked)?) {
            return Err(NotApproved::Changed);
        }
        let used: Vec<(u8, &slicer_engine::ToolUse)> = (0_u8..).zip(&slice.report.tools).filter(|(_, own)| own.grams.total() > 0.0).collect();
        let named = tools_in(&code);
        let tools: Vec<Wanted> = used
            .iter()
            .map(|(tool, own)| Wanted { tool: *tool, color: [own.tool.color.red, own.tool.color.green, own.tool.color.blue], material: own.tool.material.clone() })
            .collect();
        let is_known = |tool: &u8| tools.iter().any(|wanted| wanted.tool == *tool);
        if tools.is_empty() || !named.iter().all(is_known) || tools.len() > 1 && named.len() != tools.len() {
            return Err(NotApproved::Changed);
        }
        let gcode_md5 = hexadecimal(&Md5::digest(&code)).to_uppercase();
        let written = exported.bytes(CHECKSUM).map_err(|_| NotApproved::Changed)?;
        if !written.trim_ascii().eq_ignore_ascii_case(gcode_md5.as_bytes()) {
            return Err(NotApproved::Changed);
        }
        let kind = if model == Model::A1Mini { Kind::Package } else { Kind::Gcode };
        let mut file = match kind {
            Kind::Package => File::open(path).map_err(disk)?,
            Kind::Gcode => {
                let plain = path.with_extension("code");
                let file = File::options().read(true).write(true).create_new(true).open(&plain).map_err(disk);
                let _ = std::fs::remove_file(&plain);
                let mut file = file?;
                file.write_all(&code).map_err(disk)?;
                file
            }
        };
        let mut digest = Sha256::new();
        file.seek(SeekFrom::Start(0)).map_err(disk)?;
        let mut part = vec![0; 1 << 20];
        let mut bytes = 0;
        loop {
            let count = std::io::Read::read(&mut file, &mut part).map_err(disk)?;
            if count == 0 {
                break;
            }
            digest.update(&part[..count]);
            bytes += count as u64;
        }
        let name = job::file_name(&slice.label, &job, kind);
        let load = Load { name, job, kind, bytes, sha256: hexadecimal(&digest.finalize()), gcode_md5, plate: bed_type(&exported).unwrap_or_default(), tools };
        Ok(Self { load, file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_read_from_the_code_itself() {
        let code = b"T0\nG1 X1 ; T5\n;T7\n T2 ; change\r\nM620 S1A\nT1000\nTIMELAPSE\nT0\n";
        assert_eq!(tools_in(code), [0, 2]);
    }
}
