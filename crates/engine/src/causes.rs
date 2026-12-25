use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::gcode::{NO_OBJECT, Share, Sliced};

type Tools = BTreeMap<usize, BTreeSet<u8>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cause {
    pub from: Option<u8>,
    pub to: u8,
    pub grams: f64,
    pub used: Tools,
}

fn tools_by_layer(sliced: &Sliced, piece_of: impl Fn(u16) -> Option<usize>) -> Vec<Tools> {
    let known: Vec<Option<usize>> = (0..sliced.objects.len()).map(|object| piece_of(object as u16)).collect();
    let of_layer = |layer: usize| {
        let mut tools = Tools::new();
        let mut last = None;
        for segment in sliced.layer(layer).iter().filter(|segment| segment.object != NO_OBJECT && matches!(segment.kind.share(), Share::Piece | Share::Support)) {
            if last.replace((segment.object, segment.tool)) == Some((segment.object, segment.tool)) {
                continue;
            }
            if let Some(piece) = known.get(usize::from(segment.object)).copied().flatten() {
                tools.entry(piece).or_default().insert(segment.tool);
            }
        }
        tools
    };
    (0..sliced.layers.len()).map(of_layer).collect()
}

fn joined<'a>(layers: impl Iterator<Item = &'a Tools>) -> Tools {
    let mut all = Tools::new();
    for (piece, tools) in layers.flatten() {
        all.entry(*piece).or_default().extend(tools);
    }
    all
}

pub fn causes(sliced: &Sliced, piece_of: impl Fn(u16) -> Option<usize>) -> Vec<Cause> {
    let layers = tools_by_layer(sliced, piece_of);
    let has = |layer: usize, tool: u8| layers[layer].values().any(|tools| tools.contains(&tool));
    let mut found: BTreeMap<(Option<u8>, u8, Tools), f64> = BTreeMap::new();
    let mut changed: BTreeMap<(usize, u8), (Option<u8>, Tools)> = BTreeMap::new();
    for change in &sliced.changes {
        let after = (change.layer..layers.len()).find(|layer| has(*layer, change.to));
        let before = change.from.and_then(|from| (0..layers.len().min(change.layer + 1)).rev().find(|layer| has(*layer, from)));
        let used = joined([after, before].into_iter().flatten().map(|layer| &layers[layer]));
        changed.insert((change.layer, change.to), (change.from, used.clone()));
        *found.entry((change.from, change.to, used)).or_default() += sliced.grams(change.to, change.purged);
    }
    let whole = joined(layers.iter());
    for ((layer, tool), millimeters) in &sliced.tower_by_layer {
        let (from, used) = changed.get(&(*layer, *tool)).cloned().unwrap_or_else(|| (None, whole.clone()));
        *found.entry((from, *tool, used)).or_default() += sliced.grams(*tool, *millimeters);
    }
    let causes = found.into_iter().filter(|(_, grams)| *grams > 0.0);
    causes.map(|((from, to, used), grams)| Cause { from, to, grams, used }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gcode::{ColorChange, Kind, Layer, PrintedObject, Segment};

    #[test]
    fn each_change_names_the_pieces_and_colors_around_it() {
        let mut sliced = Sliced { objects: vec![PrintedObject::default(); 3], ..Sliced::default() };
        let layers: [&[(u16, u8)]; 3] = [&[(0, 0), (1, 0), (0, 1)], &[(1, 0), (0, 0)], &[(1, 0), (2, 2)]];
        for (index, lines) in layers.iter().enumerate() {
            sliced.layers.push(Layer { z: index as f32, height: 0.2, first: sliced.segments.len() });
            sliced.segments.extend(lines.iter().map(|(object, tool)| Segment { from: [0.0; 2], to: [1.0; 2], z: 0.0, width: 420, object: *object, kind: Kind::OuterWall, tool: *tool }));
        }
        let change = |layer, from, to| ColorChange { layer, from: Some(from), to, purged: 100.0 };
        sliced.changes = vec![change(0, 0, 1), change(1, 1, 0), change(2, 0, 2)];
        sliced.tower_by_layer = [((1, 0), 50.0), ((2, 0), 10.0)].into();
        let piece_of = |object: u16| Some(usize::from(object));
        let found = causes(&sliced, piece_of);
        let set = |tools: &[u8]| tools.iter().copied().collect::<BTreeSet<u8>>();
        let one = |from: Option<u8>, to: u8| found.iter().find(|cause| (cause.from, cause.to) == (from, to)).expect("found");
        assert_eq!(one(Some(0), 1).used, [(0, set(&[0, 1])), (1, set(&[0]))].into());
        assert_eq!(one(Some(1), 0).used, [(0, set(&[0, 1])), (1, set(&[0]))].into());
        assert!((one(Some(1), 0).grams / one(Some(0), 1).grams - 1.5).abs() < 1e-9);
        assert_eq!(one(Some(0), 2).used, [(1, set(&[0])), (2, set(&[2]))].into());
        assert_eq!(one(None, 0).used, [(0, set(&[0, 1])), (1, set(&[0])), (2, set(&[2]))].into());
        assert!((found.iter().map(|cause| cause.grams).sum::<f64>() - sliced.grams(0, 360.0)).abs() < 1e-9);
    }
}
