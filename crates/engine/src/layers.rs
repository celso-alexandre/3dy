use std::collections::BTreeSet;
use std::io::BufRead;
use std::path::Path;

use slicer_package::Package;
use slicer_threemf::layer_codes;

use crate::checks::Finding;
use crate::gcode::Sliced;
use crate::prepare::LAYER_CHANGES;
use crate::problem::{Problem, disk};

const LEAST_REACH: f32 = 0.4;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AtLayers {
    pub colors: Vec<(f32, u8)>,
    pub codes: Vec<(f32, Vec<String>)>,
}

fn written_lines(code: &str) -> Vec<String> {
    let lines = code.lines().map(|line| line.split(';').next().unwrap_or_default().trim());
    lines.filter(|line| !line.is_empty() && !line.contains(['{', '['])).map(str::to_owned).collect()
}

pub fn asked(input: &Path) -> Result<AtLayers, Problem> {
    let bad = |error: slicer_package::PackageError| Problem::BadResult { reason: format!("temporary file: {error}") };
    let package = Package::read(input).map_err(bad)?;
    if !package.contains(LAYER_CHANGES) {
        return Ok(AtLayers::default());
    }
    let bytes = package.bytes(LAYER_CHANGES).map_err(bad)?;
    let codes = layer_codes(&bytes, 1).into_iter();
    let codes = codes.filter_map(|own| Some((own.height.trim().parse().ok()?, written_lines(&own.code)))).filter(|(_, lines)| !lines.is_empty());
    let text = String::from_utf8_lossy(&bytes);
    let value = |own: &str, name: &str| own.split_once(&format!(" {name}=\"")).and_then(|(_, rest)| Some(rest.split('"').next()?.trim().to_owned()));
    let color = |own: &str| {
        let is_change = match value(own, "type") {
            Some(kind) => kind == "2",
            None => value(own, "gcode").as_deref() == Some("tool_change"),
        };
        let tool = value(own, "extruder").filter(|_| is_change)?.parse::<u8>().ok()?.checked_sub(1)?;
        Some((value(own, "top_z")?.parse().ok()?, tool))
    };
    let colors = text.split("<layer").skip(1).filter_map(|own| color(own.split('>').next()?)).collect();
    Ok(AtLayers { colors, codes: codes.collect() })
}

fn seen_codes(gcode: impl BufRead, wanted: &BTreeSet<&str>) -> std::io::Result<Vec<(f32, String)>> {
    let (mut found, mut at) = (Vec::new(), 0.0);
    for line in gcode.split(b'\n') {
        let line = line?;
        let line = String::from_utf8_lossy(&line);
        let line = line.trim();
        if let Some(comment) = line.strip_prefix(';') {
            let height = ["Z:", "Z_HEIGHT:"].iter().find_map(|mark| comment.trim_start().strip_prefix(mark)?.trim().parse().ok());
            at = height.unwrap_or(at);
        } else if let Some(known) = wanted.get(line.split(';').next().unwrap_or_default().trim()) {
            found.push((at, (*known).to_owned()));
        }
    }
    Ok(found)
}

pub fn lost(asked: &AtLayers, sliced: &Sliced, gcode: &Path) -> Result<Option<Finding>, Problem> {
    let top = sliced.layers.iter().map(|layer| layer.z).fold(0.0, f32::max);
    let reach = sliced.layers.iter().map(|layer| layer.height).fold(LEAST_REACH / 2.0, f32::max) * 2.0;
    let is_near = |first: f32, second: f32| (first - second).abs() <= reach;
    let is_printed = |height: &f32| *height <= top + 0.001;
    let mut heights: Vec<f32> = Vec::new();
    for (height, tool) in asked.colors.iter().filter(|(height, _)| is_printed(height)) {
        let mut own = sliced.layers.iter().zip(&sliced.colors_by_layer).filter(|(layer, _)| is_near(layer.z, *height));
        if !own.any(|(_, colors)| colors.contains(tool)) {
            heights.push(*height);
        }
    }
    let codes: Vec<&(f32, Vec<String>)> = asked.codes.iter().filter(|(height, _)| is_printed(height)).collect();
    if !codes.is_empty() {
        let wanted = codes.iter().flat_map(|(_, lines)| lines).map(String::as_str).collect();
        let input = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(gcode).map_err(disk)?);
        let seen = seen_codes(input, &wanted).map_err(disk)?;
        let is_there = |height: f32, line: &String| seen.iter().any(|(at, known)| known == line && is_near(*at, height));
        heights.extend(codes.iter().filter(|(height, lines)| !lines.iter().all(|line| is_there(*height, line))).map(|(height, _)| *height));
    }
    heights.sort_by(f32::total_cmp);
    heights.dedup();
    let words = |height: &f32| slicer_language::decimal(&height.to_string());
    Ok((!heights.is_empty()).then(|| Finding::LayerChangeLost { heights: heights.iter().map(words).collect() }))
}
