# Architecture


## Crates
| Crate | Owns | Depends on |
|---|---|---|
| `slicer-language` | The list of languages, which one is in use, plural forms, number marks and the texts of every crate | |
| `slicer-model` | Plain data types. No I/O. | serde |
| `slicer-layout` | How many units fit on a plate and where: outlines, purge tower, brim and support room. Pure functions, same input same result | model, editor |
| `slicer-package` | Zip container that preserves untouched entries byte for byte; Orca paint codec (`paint` module) | zip |
| `slicer-threemf` | Standard 3mf to `Document` and back, including the compatibility copy for other apps | model, package |
| `slicer-project` | `project.json` 1.0, freezing profiles, matching a saved project to an edited 3mf | model |
| `slicer-editor` | Commands, undo, revisions | model, package (to read paint) |
| `slicer-import` | STL, OBJ and GLB to a normal project; joining documents, laying flat and cutting, as editor commands | model, package, editor, threemf, profiles, layout, paint, png |
| `slicer-guard` | The sandbox of the app and the helper process that starts other programs. The only crate, with one call in the window, that has `unsafe` | serde, rustix, libc |
| `slicer-printers` | Direct printing on printers in LAN mode: two confined processes (`3dy-printer`), color mapping, one start per click, files in the printer | guard, engine, package, rustls, sha2, md-5, aes, cbc |
| `slicer-generator` | Makes a 3D model from a picture, behind the `Generator` interface of `slicer-mcp`. `trellis-cli` is the first program; it runs without network or home folder | guard, engine (the queue), mcp |
| `slicer-corpus` | Developer tool: checks every rule below on real files | all |

`slicer-threemf` and `slicer-project` do not depend on each other. The corpus tool, and later the app, joins them.

## Meaning of the model
- `Object` is a master piece. Its `ColorId`s (1-based; 0 in paint means unpainted) are private to that object. They are not project filaments.
- `Placement` puts an object on a plate. `color_map` maps the object's `ColorId`s to `SlotIndex`, the 0-based position in that plate's `palette`. Two ids mapped to one slot is a color merge. The same object can appear on several plates with different maps.
- `PlateSettings` is complete by itself. The effective value of a setting is `changes`, else the profile's frozen `values`. There is no project-wide setting anywhere in `Document`.
- `ProfileId` is `sha256:` plus the hash of the profile's canonical JSON. Profiles are never edited after creation, so plates can share them.
- `Object.overrides` and `Part.overrides` hold only what the user set on that piece, never values we wrote for other apps.
- `KNOWN` in `crates/profiles/src/catalog.rs` lists the printers a person can choose, with bed, places and nozzles. Their settings come from the installed program at run time (`general`), never from 3dy. A filament takes the values of the printer's own nozzle material (`_HS`, `_BRASS`; a zero means not set).
- A plate for another nozzle is another printer: `Machine.nozzle` is compared wherever `printer_model` is. Changing it brings the layers and walls of the new nozzle, and keeps only what the person changed.
- The Kobra X writes its purge line by line in the G-code. The other Anycubic printers purge by themselves, so `count_unseen` in `crates/engine/src/gcode.rs` adds it from the purge table of the file.
- `PaletteSlot.feeder_place` is the 0-based position in `Machine.places`, in memory and in `project.json`. Screens and printer protocols translate it.
- A purge cell that is an empty string means "not calculated yet", after a color was added or changed. The editor leaves it blank, `slicer-threemf` calculates it before writing, and slicing must refuse a plate that still has one.
- Machine limits count the colors a plate's pieces use, not the slots in its palette.
- A placement's `color_map` has exactly the colors that print on that piece. A modifier with its own color counts, because the slicer prints the region it covers in that color; a modifier without one adds nothing. Negative parts, support blockers and support enforcers never count. Because of that, the `color_map` of any existing placement is the list of colors a copy of the object needs; nothing may demand more than that.
- Settings that name a filament by number (`support_filament`, `support_interface_filament`, `wall_filament` and their other names) hold the 1-based position in that plate's own `palette` inside `PlateSettings`, and a `ColorId` inside object and part overrides. 0 means "same as the piece". `slicer-threemf` translates on load and save; the editor renumbers them when slots are reordered, removed or merged.
- `Object.reserved_colors` and `Plate.reserved_slots` list colors used by things the document does not edit: height ranges with their own color, and color changes at a layer. They count as used and are never dropped.
- For a placement in `unplaced`, a `SlotIndex` is a position in `Document.shelf`. The shelf holds every filament that only unplaced pieces or nothing at all uses.
- `Machine` belongs to the person, not to the file. `Plate.machine` is optional because a file from elsewhere has none.
- `unplaced` holds placements outside every plate. `detached` holds saved plates whose plate disappeared. `shelf` holds filaments no plate uses.
- `Transform` is the 12 numbers of a 3mf transform, in file order.
- Placement transforms are relative to their own plate's origin, not to the grid of plates that other apps use.

## Public API each crate must offer
Names are fixed. Error types and extra helpers are the owner's choice.

```rust
// slicer-package
Package::read(path: &Path) -> Result<Package, PackageError>
Package::entries(&self) -> impl Iterator<Item = &str>
Package::bytes(&self, entry: &str) -> Result<Vec<u8>, PackageError>
Package::set(&mut self, entry: &str, bytes: Vec<u8>)
Package::remove(&mut self, entry: &str)
Package::write(&self, path: &Path) -> Result<(), PackageError>   // temp file, fsync, atomic rename
paint::decode(text: &str) -> Result<Tree, PaintError>
paint::encode(tree: &Tree) -> String
paint::renumber(text: &str, map: impl Fn(u8) -> u8) -> Result<String, PaintError>
paint::states(text: &str) -> Result<BTreeSet<u8>, PaintError>

// slicer-threemf
load(package: Package) -> Result<Loaded, LoadError>
struct Loaded { document: Document, source: Source, project: Option<Vec<u8>>, evidence: Evidence, warnings: Vec<Warning> }
save(document: &Document, source: Option<&Source>, project: &dyn Fn(&Compatibility) -> Vec<u8>, path: &Path) -> Result<Saved, SaveError>

// slicer-project
freeze(profile: Profile) -> (ProfileId, Profile)
write(document: &Document, compatibility: &Compatibility, carried: &Carried) -> Vec<u8>
reconcile(document: Document, project: &[u8], evidence: &Evidence) -> Reconciled { document, notices, carried }

// slicer-editor
Editor::new(document: Document) -> Editor
Editor::document(&self) -> &Document
Editor::revision(&self) -> Revision
Editor::run(&mut self, batch: Batch) -> Result<Outcome, EditError>
Editor::undo(&mut self, by: Origin) / redo
```

`Compatibility` (what `threemf` wrote for other apps) and `Evidence` (what it found in the file) are in `slicer_model::exchange`. On load, `threemf` builds a `Document` from the standard 3mf alone, with overrides left exactly as found; `project` then removes the ones we wrote and applies the saved plates. An object used on plates with different colors is written as several file objects, one `WrittenObject` each; on load they arrive as separate objects and `project` joins them again when their tokens and paint show they are copies of one master.

`slicer-model` is shared. Additive changes are allowed when needed; keep existing names and meanings, run the whole workspace's `cargo check` after, and list the change in your report.

## Opening a file
Always in this order, in one shared function used by the window, the MCP and the checker:
1. `threemf::load`
2. with our data: `project::reconcile`; without it: `project::adopt`
3. `Editor::new`
4. `Source::accept(editor.document())`, so that what opening itself normalizes is not an edit

After this, saving with no edit changes nothing.

## Settings that point outside the file
`post_process`, custom bed paths and print-host settings found in a standard 3mf stay in its standard entries on every save, because they are not ours to delete. They never enter `project.json`, and the app never runs `post_process`; if a file has one, the person is told that it is ignored.

## Accepted losses
- A foreign value in an object's `module` key is replaced by our token.
- An `extruder` above the filament list becomes 1, as in the other apps, with a warning.

## Rules checked on real files
1. **Untouched save:** load then save with no edit gives the same set of entries, and every entry we do not own is byte-identical. Entries describing old slices are dropped only when an edit makes them stale.
2. **Round trip:** load, save, load gives an equal `Document`, warnings aside.
3. **Nothing lost:** unknown entries, keys, attributes and elements survive an edited save.
4. **Paint:** after renumbering, every painted leaf resolves to the same slot color as before.
5. **Independence:** changing any setting or color of one plate leaves the effective settings and colors of every other plate equal.
6. **Hostile input never panics:** truncated zips, zip bombs, path tricks, deep XML, huge numbers, broken paint all return errors within bounded memory and time.

## Conventions
- Text shown to a person never sits in Rust code. Each crate that needs it has one `text/<language>.toml` per language, with English keys and `{placeholders}`; code uses the key. English is the model: a test in each crate fails when a language lacks a key, a placeholder or a plural form. The same key gives the same words on screen and in the MCP. A missing key fails the build or a test. Only the files in `text` may contain another language.
- Everything in code, JSON, logs, errors and test names is English. The Portuguese word "mesa" appears only in text shown to the person; in code it is `Plate`. In `threemf`, a plate as stored by other apps is a `FilePlate` when the two must be told apart.
- English identifiers, spelled out in full (`identifier`, not `id_str` or `cfg`). No comments in code; explain in this folder when needed.
- No `unsafe`, no `unwrap` on data from files. Few dependencies.
- Tests that use generated data run in seconds. Tests that need private files belong in `slicer-corpus`, never in fixtures: no real 3mf enters the repo.

## Languages
The choice made in the window comes first (`language` in `preferences.tsv`), then the system's locale, then English. `THREEDY_LANGUAGE` overrides both. Tests that do not choose a language run in Portuguese.

To add one: a line in `LANGUAGES` (`crates/language/src/lib.rs`) with its number marks and plural family, its code in `languages!` (`catalog.rs`) at the same position, and in each `text` folder the `.toml`. `crates/mcp/text` also needs `settings.<language>.tsv` (key, name, group, option labels; what is missing shows in English) and `everyday.<language>.tsv` (words people use, and the settings they mean). Setting names come from the translations of Bambu Studio and Anycubic Slicer Next, so they match those programs. Chinese, Japanese, Korean and Thai use a font of the system and are offered only when it is there.

## Print history
`crates/mcp/src/prints.rs` appends to `prints.jsonl` in the data folder: one line when a print is sent, with the pieces, grams, cost and colors of that moment, and one line for each later state. An end is final. The time of the end is kept only when the window saw the print running before. Claude reads it with `inspect {what: [prints]}`. A plate opened in the official program is noted as such: 3dy cannot know if it was printed.

## Sandbox and helper
The window and `serve` (the session without a window) start a helper (`3dy helper`, the same program) and then lock themselves in, before any thread starts (`crates/app/src/protection.rs`). If any step fails, 3dy shows a notification and does not open. Landlock version 9 or newer is required; Fedora 45's kernel has it. The bridge (`3dy mcp`, with or without `--headless`) and `3dy compare` are not locked in.

| The window | |
|---|---|
| Reads and writes | `3dy` folders in config, data, cache and runtime, the shared slicing locks |
| Reads | System folders, the installed printer profiles, cursor themes, an optional list of model names |
| Lists names only | Visible folders in home, `/mnt`, `/media`, `/run/media`, `/srv` |
| Devices | `/dev/dri`, `/dev/nvidia*`, `/dev/shm`. The shader cache is in our own cache folder |
| Connects to | The Wayland or X11 screen. Not the session bus. Without Wayland, abstract sockets stay open, because X11 needs them |
| Never | Starting programs, network, tracing or stopping other programs, new namespaces |

**The person's files** go through the helper (`slicer_package::door`): it opens only 3mf, STL, OBJ, GLB, MTL, PNG, JPG, PLY and G-code, and replaces only 3mf files, never through a link. Hidden folders are refused, except the folder of a file given on the command line or picked in a dialog. New code that reads or writes the person's files must use `door::open`, `door::read` or `Package::write`; plain `std::fs` fails there.

**The helper** accepts a fixed list (`Errand`): read, write, two dialogs, notification, light or dark, hand a print to one of two programs, start 3dy again, slice, and links (accept, switch, open the site's page). It chooses every folder and command itself; the window sends names, texts and open files. Its folder is `~/.cache/3dy-helper`, which the window cannot write. It ends with the window and stops running slices; the printer programs it opened stay open.

**Downloads** run in a process of their own (`3dy download`), started by the helper for one link and ended with it. It reaches only TCP 443 and 53 and UDP 53, reads only system libraries, certificates and the name settings, sees no home folder, starts nothing, and writes only into the open file the helper gave it. The helper names the file and puts it in Downloads. It needs Landlock version 10. The programs to switch back to are in `3dy-helper/links.tsv`, which the window cannot write.

**Store tabs** (`Errand::Browse`, Linux): the helper starts one browser program (WebKitGTK) in bubblewrap, with the network, its own folder and no other file of the person. The window is a private Wayland display for it, over a socket pair that nobody else can join, and shows its pictures from the graphics card without copying them. Addresses must be `https`. A finished download must be a plain file in the browser's own folder; the helper moves it to Downloads and then the window may read it. A `bambustudio://` link takes the usual road of links.

**Models from pictures** (`Errand::CanMake`, `Errand::Make`): one at a time. The window decodes the picture itself and hands over a plain PNG. The helper chooses the program, looks at the memory, the graphics card and running games, and starts `trellis-cli` in its own systemd scope with a memory limit and inside `bwrap`: no network, no home folder, only the system's libraries, the graphics card, the model files (read only), its work folder and its shader cache. Closing the link stops it at once. Models and slices have separate queues and run side by side when free memory allows both with 5 GB left (`room.rs` in `slicer-engine`); otherwise the later one waits.

**Files changed by another program** are watched by the helper (`Errand::Watch`), only those the window opened through it. It tells the window the path and the version, never the content.

**Limits:** a file in a hidden folder that a second launch hands over is refused. New folders in home are not listed for Claude until 3dy starts again, but their files open.

Tests: `cargo test -p slicer-guard`, and `cargo test -p slicer-app --features commands --test takeover -- --ignored --test-threads=1` for the real window. `--commands` (driving the window from standard input) and the stand-in engine exist only with that feature; the package is built without it.
