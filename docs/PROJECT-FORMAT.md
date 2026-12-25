# project.json, version 1.0

Written and read by `crates/project`. It holds what the standard 3mf cannot.

## Name and place
One name, `application_name!` in `crates/model/src/exchange.rs`, produces everything that becomes permanent with the first release:

| Constant | Value today |
|---|---|
| `PROJECT_ENTRY` | `Auxiliaries/3dy/project.json` |
| `PROJECT_FORMAT` | `3dy/project` |
| `TOKEN_PREFIX` | `3dy:` (for the `module` key of each file object) |

## Conventions
- Compact JSON, UTF-8. Every field below is always present; an absent optional value is `null`.
- Setting names and values use Orca's names and string form: a string, or a list of strings. Numbers are refused.
- Colors are `#RRGGBBAA`. A transform is one string with the 12 numbers of a 3mf transform.
- `feeder_place` is **0-based**, the position in `Machine.places`. Palette slots in `colors` are 0-based too. Filament positions of the 3mf and an object's own colors are 1-based.
- An empty string in `purge.volumes` means "not calculated yet". It is kept, and never means zero.
- The same document and the same compatibility data always give the same bytes.

## Fields
| Field | Meaning |
|---|---|
| `format`, `version{major, minor}`, `generator` | Identify the format and the writer |
| `document_id` | Permanent project identity |
| `save_id` | Hash of the content we wrote, so equal content has an equal id |
| `profiles{id: {kind, name, source, source_version, values{}}}` | Frozen complete profiles. `kind`: `printer`, `process`, `filament` |
| `objects[]` | `{id, name, color, colors_hash, reserved_colors[], overrides{}, parts[]}`: master pieces. `reserved_colors` only tells merged colors apart: the 3mf decides which colors are reserved. `overrides` are only the person's own |
| `objects[].parts[]` | `{id, name, triangles, color, overrides{}, paint, finished?, picture_source?}`. `paint` is the master color paint, or `null` when every written copy keeps all colors apart |
| `plates[]` | `{id, label, machine, settings, placements[]}` in order. `id` is permanent, `machine` is an opaque id or `null` |
| `plates[].settings` | `{printer, process, plate_type, palette[], purge}`; `printer` and `process` are `{profile, changes{}}` |
| `plates[].settings.palette[]` | `{color, name, feeder_place, profile, changes{}}`, unused slots included |
| `plates[].settings.purge` | `{multiplier, volumes[][], into_infill, into_objects, into_support}`; the matrix follows `palette` |
| `plates[].accepted[]?` | `{warning, content, machine}`: warnings the person said are fine. `warning` is the kind, `content` a hash of the warning with its colors and places, so a changed warning is asked again; it counts only while the plate has that `machine`. At most 64, letters, digits and `_` only. Absent when empty. Copies of a plate do not get it. Whether a warning blocks printing is never read from here |
| `plates[].placements[]` | `{id, object, colors{object color: palette slot}, position}`. Two colors on one slot are a merge. `position` is `null`, because the 3mf has it |
| `unplaced[]` | Placements outside every plate, same shape |
| `detached[]` | Saved plates whose plate disappeared. Same shape as `plates[]`, but `position` is `{transform, printable}` |
| `shelf[]` | Filaments no plate uses, same shape as a palette entry |
| `units[]` | `{id, members[{object, quantity}], count, full?, full_plates?, loose?}`. `full_plates` maps a plate to its number of units; an entry whose number no longer matches is dropped. `loose` has the ids of placements that are extra pieces of the unit, not counted in `count`; ids no longer on a plate are dropped. Every object is in exactly one unit. `full: {extra_gap_tenths}` is there only while the unit fills its plates; if the count in the file changed outside, it is dropped. `quantity` is at least 1. Prices are never stored |
| `pictures?` | `{hash of the PNG: PNG in base64}`: small copies of the pictures behind textured pieces, each once. Absent when there are none |
| `written` | Evidence of what we wrote for other apps, never settings |
| `written.filaments[]` | `{position, color, kind, preset}` |
| `written.project{}` | Project-wide settings |
| `written.plates[]` | `{id, index, palette[], settings{}}`. `palette[i]` is the 3mf filament of slot `i`, 0 if not written |
| `written.objects[]` | One per file object: `{token, object, plate, placements[], colors{object color: filament}, settings{}, parts[]}` |

Also here: `machine`, slot names, `placements`, color merges, master paint, `unplaced`, `shelf`, `units`, part overrides, and one `written.objects` entry per file object. The draft's `filaments[]` became `written.filaments`, and `seen` was replaced by the fields above.

### Master paint
A string of words separated by one space, in triangle order: `-12` skips 12 unpainted triangles, `0C` paints one, `0C*5` paints five in a row. Characters other than letters and digits are written as `%XX`. It is stored as soon as one written copy merges colors, so deleting the full-color plate in another app does not lose the master.

### Finished paint
`objects[].parts[].finished` marks where the paint was made on purpose in 3dy (fills, strokes, stickers, and Claude's painting), so that a color growing from somewhere else goes around it. Same words as the master paint; any painted piece of a triangle (state 1) is finished. It is absent when nothing is marked, so older files open as before. It is used only while the part has the same number of triangles, it never changes how the piece looks, and it is not written in the standard 3mf. It survived a save in Bambu Studio and in Anycubic Slicer Next. Without it (paint from another program) only small details are protected, and nothing is stored about them.

### Picture source
A textured OBJ becomes paint, and the paint does not know its picture. So that the picture can be replaced later, `objects[].parts[].picture_source` keeps `{kind, pictures[{id, name, width, height}], most_colors, places}`:
- `kind` is `"texture"`; another kind is ignored on reading.
- `id` points into the top `pictures`. The copy is a new PNG with a longest side of at most 1024 pixels and at most 2 MiB; `width` and `height` are those of the original. Making it anew also drops everything a photo carries besides its pixels.
- `name` is the file name only. No path is ever written.
- `most_colors` is the number of colors asked for on import.
- `places` (base64) says which spot of which picture each triangle shows: per triangle one byte (bits 0 to 2: that corner has the same place as the last time its point was seen; bit 3: a picture number follows, 255 for none), then for each other corner two signed numbers, 7 bits per byte, in 1/16384 of the picture, as the difference to the corner before.

Limits: 12 MiB per part, 24 MiB per project, 64 pictures per part. What does not fit is left out, and the piece then answers "source not known", as do older files, files from other programs, and a part whose number of triangles changed. Stickers (eyes, mouth, cheeks) are drawn shapes without a picture, so they have no source.

### Profile id
`sha256:` plus the hash of the compact JSON `{kind, name, source, source_version, values}` with sorted settings, after private values are removed. A profile whose content does not match its id gets its true id on reading, with a notice.

## Versions
- **Higher minor:** applied. Unknown fields are returned in `Carried` and written back by `write`, next to the same plate, object, part, placement or palette slot. Slots have no id: they are followed by the pieces that use them, equal content, and position, also when moved, recolored or on a plate that became detached. The fields of a removed slot go with it; an unused slot that was moved and recolored at once can lose them.
- **Higher major:** not applied. The document comes from the standard 3mf, the caller gets `ProjectNewer`, and `write` returns the original bytes. Changes made meanwhile then live only in the standard 3mf, as if another app had made them. To replace the newer project on purpose, call `write` with `Carried::default()`.
- **Damaged:** not applied, with `ProjectDamaged`. The next save replaces it.
- **Empty bytes** with our tokens in the 3mf: `ProjectMissing`.

## Privacy
Never written, wherever they appear:
- settings: `print_host`, `printhost_*`, `host_type`, `bbl_use_printhost`, `bed_custom_model`, `bed_custom_texture`, `post_process`, and names containing `password`, `access_code`, `api_key`, `apikey`, `auth_token` or `serial_number`;
- values and names that look like a path, email, IPv4 or hardware address, or a 15-character serial number.

`adopt` removes the same values from profiles and from `changes`, so the open document equals the reopened one. The rule is `slicer_model::private`, which `slicer-threemf` also uses: these values stay in the standard 3mf, and their absence from the document is not an edit. A private override of a piece stays in the document and the 3mf, never here.

G-code text is not filtered. `MachineId` must be an opaque id made by the app, never a serial number.

## Reading untrusted input
Limits: 64 MiB, 48 levels, 4 million values, 4,096 plates, 100,000 objects and parts, 500,000 placements, 20,000 profiles, 100,000 units, 256 slots per palette. Types are strict; repeated plate, object or unit ids and references to missing profiles or objects refuse the project.

`reconcile` reports every G-code value that differs from the plate's frozen profile. The frozen profile itself also comes from the file, so before slicing the app must call `custom_gcode(document, known)` with its installed profiles.

## Opening a file that another app saved
The standard 3mf decides geometry, paint, colors, labels, plate order and which pieces are where. Settings come from here.

**Objects** are matched by token, else by name and triangle counts. If several fit, settings, colors and label decide, and the plate is marked for checking. Copies that still agree become one master again. A copy that was repainted, reshaped or got its own settings becomes a separate object. If only a merged copy is left and it was repainted, the full-color master stays in `Document.objects` without a placement.

**Plates** score 4 × shared pieces (Jaccard) + instance overlap + 2 × same label + 0.25 × same position; best pairs first.

| Case | Result |
|---|---|
| Nothing in the file differs from what we wrote | Matched by position, no question |
| Clear winner, margin of at least 1 | Applied |
| Margin under 1, label only, score under 1, label of another plate, uncertain piece or filament | Applied, with `CheckPlate` and the reasons |
| Equal labels and no pieces, or empty plates without a label, after an outside save | Applied by position, with `CheckPlate` |
| New plate with pieces of one saved plate | Copy of that plate's settings, `PlateAdded` |
| New plate with pieces of several | Copy of the plate with most pieces, `PlateAdded` and `CheckPlate` |
| Other new plate | The project-wide settings of the file, `PlateAdded` |
| Saved plate without a plate | Moved to `detached` without placements, `PlateDetached` lists its pieces outside plates |

**Units** are restored after the objects.

| Case | Result |
|---|---|
| Copies returned as separate but equal objects, with our tokens | One object again, in its unit |
| New object, or a copy that was changed and became its own object | Its own unit, with `count` = its pieces on plates |
| Member that no longer exists | Dropped, `ObjectRemoved`. A unit without members disappears |
| Count differs from the pieces on plates | The file wins. `UnitCountChanged` has the `saved` and `found` numbers, also when the unit disappeared (`found` is 0). Pieces are never added or removed |
| Uneven members, for example 12 boxes and 47 of 48 feet | Kept. The count is still 12, so there is no notice here; the editor reports `IncompleteUnits` |
| Object in two units, or an unknown object | The first unit keeps it; an unknown one is dropped |

The count is the largest number of units any member has pieces for, rounded up. The editor and this crate share that rule, `settle_units` in `slicer-model`. Pieces outside plates and on detached plates do not count. A copy that another app resized through its placement keeps its size and stays in the object; the editor reports it as `CopiesDiffer`.

**Reserved colors and filament numbers.** `Object.reserved_colors` and `Plate.reserved_slots` come from the 3mf and are translated to the master's colors and the saved palette; a missing color becomes a new slot. Copies that are joined unite their reserved colors. A detached plate has no reserved slots. `support_filament` and similar settings are palette positions in `plates[].settings` and colors of the piece in `overrides`, but 3mf filament numbers in `written` and in notices. They are compared as filaments, so a reordered list is not a change. To apply a found number to a plate, translate it to a palette position first.

**Settings**

| Found in the 3mf | Winner |
|---|---|
| Same as `written`, after ignoring noise | Ours |
| Project-wide value changed | Ours. `ProjectSettingChanged` lists the plates it would change; `deliberate` is false when the other app does not list it as changed |
| Object or part override changed or added | The file, for that object only |
| Our override removed | Ours, with a notice |
| Plate setting changed or dropped | Ours, with a notice |
| Filament color changed | The file. Purge cells of that slot come from the file, or become empty |
| Filament type or preset changed | Ours, with a notice |
| Piece on another plate | Takes that plate's settings. Missing colors are added as slots without a feeder place |

Noise: `50` and `["50"]`, `15%` and `15.0%`, padded lists, renamed settings and values from Orca's and Bambu's own conversion code, `(file.3mf)` after preset names, and added or dropped project-wide settings.
