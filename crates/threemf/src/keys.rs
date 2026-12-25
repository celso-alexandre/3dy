use std::collections::HashSet;
use std::sync::LazyLock;

type Names = LazyLock<HashSet<&'static str>>;

static FILAMENT: Names = LazyLock::new(|| include_str!("keys/filament.txt").lines().collect());
static PRINTER: Names = LazyLock::new(|| include_str!("keys/printer.txt").lines().collect());
static PROCESS: Names = LazyLock::new(|| include_str!("keys/process.txt").lines().collect());
static OBJECT: Names = LazyLock::new(|| include_str!("keys/object.txt").lines().collect());

pub const REFERENCES: [&str; 13] = [
    "wall_filament",
    "sparse_infill_filament",
    "solid_infill_filament",
    "outer_wall_filament_id",
    "inner_wall_filament_id",
    "sparse_infill_filament_id",
    "internal_solid_filament_id",
    "top_surface_filament_id",
    "bottom_surface_filament_id",
    "brim_filament_id",
    "support_filament",
    "support_interface_filament",
    "wipe_tower_filament",
];

pub const SUPPORT_REFERENCES: [&str; 2] = ["support_filament", "support_interface_filament"];
pub const REPLACED_BY_OBJECT: [&str; 3] = ["wall_filament", "sparse_infill_filament", "solid_infill_filament"];
pub const PURGE_TARGETS: [&str; 3] = ["flush_into_infill", "flush_into_objects", "flush_into_support"];
pub const TOWER: [&str; 2] = ["wipe_tower_x", "wipe_tower_y"];

const SPECIAL: [&str; 41] = [
    "name",
    "from",
    "version",
    "type",
    "include",
    "inherits",
    "inherits_group",
    "different_settings_to_system",
    "compatible_machine_expression_group",
    "compatible_process_expression_group",
    "compatible_printers",
    "compatible_printers_condition",
    "compatible_prints",
    "compatible_prints_condition",
    "print_compatible_printers",
    "upward_compatible_machine",
    "print_settings_id",
    "printer_settings_id",
    "filament_settings_id",
    "filament_colour",
    "filament_colour_info",
    "filament_self_index",
    "filament_map",
    "filament_map_2",
    "filament_map_mode",
    "filament_volume_map",
    "filament_nozzle_map",
    "filament_diameter_map",
    "filament_dev_value_count",
    "curr_bed_type",
    "flush_multiplier",
    "printer_flush_multiplier",
    "flush_volumes_matrix",
    "flush_volumes_vector",
    "transmittance_matrix",
    "first_layer_print_sequence",
    "other_layers_print_sequence",
    "other_layers_print_sequence_nums",
    "filament_timestamp",
    "print_timestamp",
    "printer_timestamp",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Special,
    Filament,
    Printer,
    Process,
}

pub fn class(key: &str) -> Class {
    if SPECIAL.contains(&key) || PURGE_TARGETS.contains(&key) || TOWER.contains(&key) {
        Class::Special
    } else if FILAMENT.contains(key) {
        Class::Filament
    } else if PRINTER.contains(key) {
        Class::Printer
    } else if PROCESS.contains(key) {
        Class::Process
    } else if key.starts_with("filament_") {
        Class::Filament
    } else if ["machine_", "printer_", "extruder_", "nozzle_"].iter().any(|prefix| key.starts_with(prefix)) {
        Class::Printer
    } else {
        Class::Process
    }
}

pub fn is_known(key: &str) -> bool {
    FILAMENT.contains(key) || PRINTER.contains(key) || PROCESS.contains(key)
}

pub fn is_object_capable(key: &str) -> bool {
    (OBJECT.contains(key) || PURGE_TARGETS.contains(&key)) && !REFERENCES.contains(&key)
}

pub fn is_reference(key: &str) -> bool {
    REFERENCES.contains(&key)
}

const NOT_A_SETTING: [&str; 11] = [
    "name",
    "extruder",
    "module",
    "matrix",
    "mesh_shared_id",
    "volume_type",
    "part_type",
    "modifier",
    "texture_displacement",
    "face_count",
    "orca:imported_parts_hidden",
];

pub fn is_piece_setting(key: &str) -> bool {
    !NOT_A_SETTING.contains(&key) && !key.starts_with("source_") && !key.contains(':')
}
