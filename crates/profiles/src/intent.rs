const ALWAYS_KEPT: [&str; 17] = [
    "bottom_shell_layers",
    "brim_object_gap",
    "brim_type",
    "brim_width",
    "enable_support",
    "initial_layer_print_height",
    "layer_height",
    "raft_layers",
    "sparse_infill_density",
    "sparse_infill_pattern",
    "support_on_build_plate_only",
    "support_style",
    "support_threshold_angle",
    "support_type",
    "top_shell_layers",
    "wall_generator",
    "wall_loops",
];

const KEPT_WHEN_CHANGED: [&str; 55] = [
    "align_infill_direction_to_model",
    "alternate_extra_wall",
    "avoid_crossing_wall_includes_support",
    "bottom_shell_thickness",
    "bottom_surface_density",
    "bottom_surface_pattern",
    "bridge_angle",
    "counterbore_hole_bridging",
    "detect_narrow_internal_solid_infill",
    "detect_thin_wall",
    "enable_prime_tower",
    "enable_support_ironing",
    "enforce_support_layers",
    "ensure_vertical_shell_thickness",
    "extra_perimeters_on_overhangs",
    "fill_multiline",
    "filter_out_gap_fill",
    "independent_support_layer_height",
    "infill_anchor",
    "infill_anchor_max",
    "infill_combination",
    "infill_direction",
    "infill_wall_overlap",
    "interface_shells",
    "internal_solid_infill_pattern",
    "is_infill_first",
    "max_bridge_length",
    "min_bead_width",
    "min_feature_size",
    "minimum_sparse_infill_area",
    "only_one_wall_first_layer",
    "only_one_wall_top",
    "precise_outer_wall",
    "precise_z_height",
    "prime_tower_brim_width",
    "prime_tower_width",
    "print_order",
    "print_sequence",
    "reduce_crossing_wall",
    "skeleton_infill_density",
    "skin_infill_density",
    "skin_infill_depth",
    "solid_infill_direction",
    "spiral_mode",
    "spiral_mode_max_xy_smoothing",
    "spiral_mode_smooth",
    "staggered_inner_seams",
    "symmetric_infill_y_axis",
    "top_shell_thickness",
    "top_surface_density",
    "top_surface_pattern",
    "wall_direction",
    "wall_distribution_count",
    "wall_sequence",
    "wipe_tower_no_sparse_layers",
];

const CHOICES_WITH_ONE_NORMAL: [&str; 15] = [
    "bottom_surface_pattern",
    "detect_thin_wall",
    "fuzzy_skin",
    "infill_combination",
    "interface_shells",
    "interlocking_beam",
    "internal_solid_infill_pattern",
    "ironing_type",
    "only_one_wall_top",
    "print_sequence",
    "reduce_crossing_wall",
    "seam_position",
    "spiral_mode",
    "top_surface_pattern",
    "wall_sequence",
];

const KEPT_FAMILIES: [&str; 14] = [
    "brim_",
    "fuzzy_skin",
    "interlocking_",
    "ironing_",
    "mmu_segmented_region_",
    "raft_",
    "scarf_",
    "seam_",
    "skirt_",
    "support_",
    "tree_support_",
    "wall_transition_",
    "xy_contour_",
    "xy_hole_",
];

const MACHINE_ENDINGS: [&str; 6] = ["_acceleration", "_flow", "_flow_ratio", "_jerk", "_line_width", "_speed"];

const PALETTE_REFERENCES: [&str; 13] = [
    "bottom_surface_filament_id",
    "brim_filament_id",
    "inner_wall_filament_id",
    "internal_solid_filament_id",
    "outer_wall_filament_id",
    "solid_infill_filament",
    "sparse_infill_filament",
    "sparse_infill_filament_id",
    "support_filament",
    "support_interface_filament",
    "top_surface_filament_id",
    "wall_filament",
    "wipe_tower_filament",
];

pub const TOWER_POSITION: [&str; 2] = ["wipe_tower_x", "wipe_tower_y"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Always,
    WhenChanged,
    Palette,
    Machine,
}

pub fn always_kept() -> impl Iterator<Item = &'static str> {
    ALWAYS_KEPT.iter().copied()
}

pub fn choices_with_one_normal() -> impl Iterator<Item = &'static str> {
    CHOICES_WITH_ONE_NORMAL.iter().copied()
}

pub fn palette_references() -> impl Iterator<Item = &'static str> {
    PALETTE_REFERENCES.iter().copied()
}

pub fn intent(key: &str) -> Intent {
    if ALWAYS_KEPT.contains(&key) {
        Intent::Always
    } else if PALETTE_REFERENCES.contains(&key) {
        Intent::Palette
    } else if KEPT_WHEN_CHANGED.contains(&key)
        || (KEPT_FAMILIES.iter().any(|family| key.starts_with(family))
            && !MACHINE_ENDINGS.iter().any(|ending| key.ends_with(ending)))
    {
        Intent::WhenChanged
    } else {
        Intent::Machine
    }
}
