use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::TAU;
use std::sync::Arc;

use serde_json::Value;
use slicer_editor::{Command, MissingPlacements, ObjectTarget, shape_change};
use slicer_layout::make_room;
use slicer_model::{
    ColorId, Document, Mesh, Object, ObjectId, PaletteSlot, Part, PartId, PartKind, PartPaint, Placement, Plate, PlateId,
    Settings, SlotIndex,
};

use super::compile::{Compiler, object_target, plate_target};
use super::settings::material;
use super::{numbers, text, whole};
use crate::answer::Answer;
use crate::bounds::{apply, linear, transform};
use crate::text::fail;

type Shape = (Vec<[f32; 3]>, Vec<[u32; 3]>);

const SIDES: u32 = 64;

fn block() -> Shape {
    let corner = |index: u32| [index & 1, index >> 1 & 1, index >> 2 & 1].map(|bit| bit as f32);
    let vertices = (0..8).map(corner).map(|[x, y, z]| [x - 0.5, y - 0.5, z]).collect();
    let sides = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    (vertices, sides.into_iter().flat_map(|[a, b, c, d]| [[a, b, c], [a, c, d]]).collect())
}

fn cylinder() -> Shape {
    let ring = |z: f32| {
        (0..SIDES).map(move |side| {
            let (sine, cosine) = (side as f32 * TAU / SIDES as f32).sin_cos();
            [cosine / 2.0, sine / 2.0, z]
        })
    };
    let vertices = ring(0.0).chain(ring(1.0)).chain([[0.0, 0.0, 0.0], [0.0, 0.0, 1.0]]).collect();
    let (bottom, top) = (2 * SIDES, 2 * SIDES + 1);
    let wedge = |side: u32| {
        let next = (side + 1) % SIDES;
        let (above, next_above) = (SIDES + side, SIDES + next);
        [[side, next, next_above], [side, next_above, above], [bottom, next, side], [top, above, next_above]]
    };
    (vertices, (0..SIDES).flat_map(wedge).collect())
}

impl Compiler<'_> {
    pub fn add_part(&mut self, operation: &Value) -> Result<(), Answer> {
        let object = self.one_object(text(operation, "piece").unwrap_or_default())?;
        let state = self.state()?;
        let model = state.document.objects.get(&object).ok_or_else(|| self.missing(""))?;
        let Some((plate, placement)) = state.copies(&object).next() else { return Err(self.missing("")) };
        let shape = linear(&placement.transform);
        let bounds = self.measures.object(model, &shape).ok_or_else(|| fail!("invalid_shape"))?;
        let size = numbers::<3>(operation, "size_mm").ok_or_else(|| fail!("bad_arguments"))?.map(|size| size as f32);
        let [x, y, z] = numbers::<3>(operation, "at_mm").unwrap_or_default();
        let middle = bounds.center();
        let offset = [middle[0] + x, middle[1] + y, bounds.low[2] + z];
        let (vertices, triangles) = if text(operation, "shape") == Some("cylinder") { cylinder() } else { block() };
        let vertices =
            vertices.into_iter().map(|vertex| std::array::from_fn(|axis| vertex[axis] * size[axis])).collect();
        let inverse = shape_change(&transform(&shape, [0.0; 3]), &slicer_model::Transform::IDENTITY);
        let inverse = inverse.ok_or_else(|| fail!("invalid_shape"))?;
        let color = match whole(operation, "color") {
            Some(number) => {
                let slot = self.slot(plate, number)?;
                Some(self.color_of_slot(model, &plate.id, slot)?)
            }
            None => None,
        };
        let kind = match text(operation, "kind").unwrap_or_default() {
            "negative" => PartKind::Negative,
            "modifier" => PartKind::Modifier,
            "support_blocker" => PartKind::SupportBlocker,
            "support_enforcer" => PartKind::SupportEnforcer,
            _ => PartKind::Normal,
        };
        let part = Part {
            id: PartId(String::new()),
            name: text(operation, "name").or(text(operation, "shape")).unwrap_or_default().to_owned(),
            kind,
            mesh: Arc::new(Mesh { vertices, triangles }),
            paint: Arc::new(PartPaint::default()),
            transform: transform(&inverse, apply(offset, &inverse)),
            color,
            overrides: Settings::new(),
            source: None,
        };
        self.push(Command::AddPart {
            name: text(operation, "as").map(str::to_owned),
            object: object_target(&object),
            part: Box::new(part),
            colors: color.into_iter().collect(),
        });
        Ok(())
    }

    pub fn import(&mut self, operation: &Value, document: &Document) -> Result<(), Answer> {
        if text(operation, "plate") == Some("new") {
            return self.import_plates(document);
        }
        let plate = self.plate(text(operation, "plate").unwrap_or_default())?;
        let mut done: BTreeSet<&ObjectId> = BTreeSet::new();
        for own in &document.plates {
            for placement in &own.placements {
                if done.insert(&placement.object) {
                    self.import_piece(operation, document, (own, placement), &plate, done.len())?;
                }
            }
        }
        if done.is_empty() { Err(fail!("empty_file").with("op", self.operation)) } else { Ok(()) }
    }

    fn import_piece(
        &mut self,
        operation: &Value,
        document: &Document,
        (own, placement): (&Plate, &Placement),
        plate: &PlateId,
        number: usize,
    ) -> Result<(), Answer> {
        let Some(object) = document.objects.get(&placement.object) else { return Ok(()) };
        let state = self.state()?;
        let target = state.plate(plate).ok_or_else(|| self.missing(""))?;
        let guest = ObjectId("guest".to_owned());
        let mut with_guest = state.document.clone();
        with_guest.objects.insert(guest.clone(), Object { id: guest.clone(), ..object.clone() });
        with_guest.unplaced.push(Placement { object: guest.clone(), ..placement.clone() });
        let missing = MissingPlacements { object: guest, plate: Some(plate.clone()), placements: 1 };
        let room = make_room(&with_guest, self.machines, &[missing], Some(plate), 0.0);
        let (commands, positions) = room.map_err(|problem| self.no_room(&state, &problem))?;
        let place = positions.into_iter().flat_map(|own| own.transforms).next().ok_or_else(|| fail!("invalid_shape"))?;
        commands.into_iter().for_each(|command| self.push(command));
        let mut palette: Vec<PaletteSlot> = target.settings.palette.clone();
        let mut map: BTreeMap<ColorId, SlotIndex> = BTreeMap::new();
        for (color, slot) in &placement.color_map {
            let Some(wanted) = own.settings.palette.get(usize::from(slot.0)) else { continue };
            let kind = material(document, wanted);
            let is_same = |known: &PaletteSlot| known.color == wanted.color && material(&state.document, known) == kind;
            let index = palette.iter().position(is_same).unwrap_or_else(|| {
                let alike = target.settings.palette.iter().find(|known| material(&state.document, known) == kind);
                let filament = alike.map_or_else(|| wanted.filament.clone(), |known| known.filament.clone());
                if let Some(profile) = document.profiles.get(&filament.profile).filter(|_| alike.is_none()) {
                    self.push(Command::AddProfiles { profiles: vec![(filament.profile.clone(), profile.clone())] });
                }
                let slot = PaletteSlot { feeder_place: None, filament, ..wanted.clone() };
                palette.push(slot.clone());
                self.push(Command::AddColor { plate: plate_target(plate), slot });
                palette.len() - 1
            });
            map.insert(*color, SlotIndex(u8::try_from(index).unwrap_or(u8::MAX)));
        }
        let name = match text(operation, "as") {
            Some(name) if number == 1 => name.to_owned(),
            Some(name) => format!("{name}/piece {number}"),
            None => format!("import {} {number}", self.operation),
        };
        self.push(Command::AddObject {
            name: Some(name.clone()),
            object: Box::new(object.clone()),
            colors: map.keys().copied().collect(),
        });
        self.push(Command::AddPiece {
            name: None,
            plate: Some(plate_target(plate)),
            object: ObjectTarget::New(name),
            transform: place,
            color_map: map,
        });
        Ok(())
    }

    pub fn one_object(&mut self, name: &str) -> Result<ObjectId, Answer> {
        let mut objects = self.objects(&[name.to_owned()])?;
        match objects.pop() {
            Some(object) if objects.is_empty() => Ok(object),
            _ => Err(self.wrong(name)),
        }
    }
}
