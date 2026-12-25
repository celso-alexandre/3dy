use slicer_model::{SettingValue, Settings};

const RENAMED_SETTINGS: [(&str, &str); 26] = [
    ("sparse_infill_filament_id", "sparse_infill_filament"),
    ("infill_extruder", "sparse_infill_filament"),
    ("internal_solid_filament_id", "solid_infill_filament"),
    ("solid_infill_extruder", "solid_infill_filament"),
    ("top_surface_filament_id", "solid_infill_filament"),
    ("bottom_surface_filament_id", "solid_infill_filament"),
    ("top_solid_infill_filament", "solid_infill_filament"),
    ("bottom_solid_infill_filament", "solid_infill_filament"),
    ("outer_wall_filament_id", "wall_filament"),
    ("inner_wall_filament_id", "wall_filament"),
    ("outer_wall_filament", "wall_filament"),
    ("inner_wall_filament", "wall_filament"),
    ("wall_filament_id", "wall_filament"),
    ("perimeter_extruder", "wall_filament"),
    ("support_material_extruder", "support_filament"),
    ("support_material_interface_extruder", "support_interface_filament"),
    ("enable_wipe_tower", "enable_prime_tower"),
    ("wipe_tower_width", "prime_tower_width"),
    ("wipe_tower_brim_width", "prime_tower_brim_width"),
    ("prime_volume", "filament_prime_volume"),
    ("wiping_volume", "filament_prime_volume"),
    ("bridge_fan_speed", "overhang_fan_speed"),
    ("sparse_infill_anchor", "infill_anchor"),
    ("sparse_infill_anchor_max", "infill_anchor_max"),
    ("bottom_solid_infill_flow_ratio", "initial_layer_flow_ratio"),
    ("tool_change_gcode", "change_filament_gcode"),
];
const FILAMENT_REFERENCES: [&str; 7] = [
    "brim_filament_id",
    "solid_infill_filament",
    "sparse_infill_filament",
    "support_filament",
    "support_interface_filament",
    "wall_filament",
    "wipe_tower_filament",
];
const IDENTITY_SETTINGS: [&str; 24] = [
    "compatible_machine_expression_group",
    "compatible_printers",
    "compatible_process_expression_group",
    "curr_bed_type",
    "default_filament_profile",
    "default_print_profile",
    "different_settings_to_system",
    "filament_colour",
    "filament_colour_type",
    "filament_ids",
    "filament_map",
    "filament_map_mode",
    "filament_multi_colour",
    "filament_nozzle_map",
    "filament_settings_id",
    "filament_type",
    "filament_volume_map",
    "from",
    "inherits",
    "inherits_group",
    "name",
    "print_settings_id",
    "printer_settings_id",
    "version",
];
const PLATE_BOOKKEEPING: [&str; 14] = [
    "filament_map_mode",
    "filament_maps",
    "filament_nozzle_maps",
    "filament_volume_maps",
    "gcode_file",
    "locked",
    "pattern_bbox_file",
    "pattern_file",
    "pick_file",
    "plater_id",
    "plater_name",
    "thumbnail_file",
    "thumbnail_no_light_file",
    "top_file",
];
const TOLERANCE: f64 = 1e-5;

pub fn is_identity(setting: &str) -> bool {
    IDENTITY_SETTINGS.contains(&setting)
}

pub fn is_plate_bookkeeping(setting: &str) -> bool {
    PLATE_BOOKKEEPING.contains(&setting)
}

pub fn common_name(setting: &str) -> &str {
    RENAMED_SETTINGS
        .iter()
        .find(|(other, _)| *other == setting)
        .map_or(setting, |(_, common)| common)
}

pub fn is_filament_reference(setting: &str) -> bool {
    FILAMENT_REFERENCES.contains(&common_name(setting))
}

pub fn lookup<'a>(settings: &'a Settings, setting: &str) -> Option<&'a SettingValue> {
    settings.get(setting).or_else(|| {
        let common = common_name(setting);
        settings.iter().find(|(other, _)| common_name(other) == common).map(|(_, value)| value)
    })
}

pub fn same_value(setting: &str, first: &SettingValue, second: &SettingValue) -> bool {
    if first == second {
        return true;
    }
    let (first, second) = (elements(first), elements(second));
    let (short, long) = if first.len() <= second.len() { (first, second) } else { (second, first) };
    if short.iter().chain(long).all(|text| text.trim().is_empty()) {
        return true;
    }
    let (Some(head), Some(tail)) = (short.first(), short.last()) else {
        return false;
    };
    let (common, padding) = long.split_at(short.len());
    let same = |first: &String, second: &String| same_text(setting, first, second);
    short.iter().zip(common).all(|(first, second)| same(first, second))
        && (padding.iter().all(|text| same(text, tail)) || padding.iter().all(|text| same(text, head)))
}

fn elements(value: &SettingValue) -> &[String] {
    match value {
        SettingValue::One(text) => std::slice::from_ref(text),
        SettingValue::Many(texts) => texts,
    }
}

fn same_text(setting: &str, first: &str, second: &str) -> bool {
    let (first, second) = (normal(setting, first), normal(setting, second));
    first == second
        || first.starts_with('#') && first.eq_ignore_ascii_case(second)
        || matches!((number(first), number(second)), (Some(first), Some(second)) if close(first, second))
}

fn close(first: (f64, bool), second: (f64, bool)) -> bool {
    first.1 == second.1 && (first.0 - second.0).abs() <= TOLERANCE * first.0.abs().max(second.0.abs()).max(1.0)
}

fn number(text: &str) -> Option<(f64, bool)> {
    let (digits, percent) = text.strip_suffix('%').map_or((text, false), |digits| (digits, true));
    let plain = digits.bytes().all(|byte| byte.is_ascii_digit() || b"+-.eE".contains(&byte));
    let value = digits.parse::<f64>().ok().filter(|value| plain && value.is_finite())?;
    Some((value, percent))
}

fn normal<'a>(setting: &str, text: &'a str) -> &'a str {
    let text = text.trim();
    match (setting, text) {
        ("ensure_vertical_shell_thickness", "1" | "enabled") => "ensure_all",
        ("ensure_vertical_shell_thickness", "0" | "partial") => "ensure_moderate",
        ("support_type", "normal") => "normal(manual)",
        ("support_type", "tree") => "tree(manual)",
        ("support_type", "hybrid(auto)") => "tree(auto)",
        ("support_base_pattern", "none") => "hollow",
        ("tree_support_wall_count", "-1") => "0",
        ("overhang_fan_threshold", "5%") => "10%",
        ("draft_shield", "limited") => "0",
        ("wall_direction", "auto") => "ccw",
        ("bed_type", "SuperTack Plate") => "Supertack Plate",
        (_, "zig-zag") if setting.ends_with("_pattern") => "rectilinear",
        (_, "globalmonotonicline") if setting.ends_with("_pattern") => "monotonicline",
        (_, "true" | "enabled" | "enable") => "1",
        (_, "false" | "disabled" | "disable") => "0",
        _ => text,
    }
}

pub fn preset_name(preset: &str) -> &str {
    let trimmed = preset.trim();
    let base = trimmed
        .strip_suffix(')')
        .and_then(|text| text.rsplit_once('('))
        .filter(|(_, file)| file.to_ascii_lowercase().ends_with(".3mf"))
        .map(|(base, _)| base.trim_end());
    match base {
        None => trimmed,
        Some(base) => match base.rsplit_once('-') {
            Some((name, copy)) if !copy.is_empty() && copy.bytes().all(|byte| byte.is_ascii_digit()) => name,
            _ => base,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str) -> SettingValue {
        SettingValue::One(text.into())
    }

    fn many(texts: &[&str]) -> SettingValue {
        SettingValue::Many(texts.iter().map(|text| (*text).into()).collect())
    }

    #[test]
    fn noise_seen_in_real_saves_is_equal() {
        for (setting, first, second) in [
            ("bridge_speed", many(&["50"]), one("50")),
            ("default_jerk", one("0"), many(&["0"])),
            ("enable_arc_fitting", one("1"), one("enabled")),
            ("ensure_vertical_shell_thickness", one("enabled"), one("ensure_all")),
            ("filament_mixed_gradient_curve", many(&[""]), many(&["", "", ""])),
            ("filament_notes", one(""), many(&["", ""])),
            ("internal_solid_infill_pattern", one("zig-zag"), one("rectilinear")),
            ("pressure_advance", many(&["0.02", "0.02"]), many(&["0.02", "0.02", "0.02", "0.02"])),
            ("tree_support_wall_count", one("-1"), one("0")),
            ("wipe_tower_x", many(&["200.0", "200.0"]), many(&["200", "200"])),
            ("filament_colour", one("#8b5a2b"), one("#8B5A2B")),
            ("sparse_infill_density", one("15%"), one("15.0%")),
        ] {
            assert!(same_value(setting, &first, &second), "{setting}");
            assert!(same_value(setting, &second, &first), "{setting}");
        }
    }

    #[test]
    fn real_differences_are_kept() {
        for (setting, first, second) in [
            ("layer_height", one("0.12"), one("0.16")),
            ("sparse_infill_density", one("15%"), one("15")),
            ("nozzle_temperature", many(&["220", "230"]), many(&["230", "220"])),
            ("nozzle_temperature", many(&["220", "230"]), one("220")),
            ("enable_support", one("0"), one("1")),
            ("seam_position", one("nearest"), one("aligned")),
            ("brim_type", one(""), one("no_brim")),
        ] {
            assert!(!same_value(setting, &first, &second), "{setting}");
            assert!(!same_value(setting, &second, &first), "{setting}");
        }
    }

    #[test]
    fn preset_suffixes_are_removed() {
        assert_eq!(preset_name("Generic PLA @BBL A1-1(a4.inj.3mf)"), "Generic PLA @BBL A1");
        assert_eq!(preset_name("Generic PLA @BBL A1(work.3mf)"), "Generic PLA @BBL A1");
        assert_eq!(preset_name("My PLA (silk)"), "My PLA (silk)");
        assert_eq!(preset_name("PETG-1"), "PETG-1");
    }
}
