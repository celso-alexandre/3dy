use crate::model::{Pair, Reason, Roll, Wanted};

fn material(name: &str) -> String {
    let upper: String = name.to_uppercase().chars().filter(|letter| letter.is_ascii_alphanumeric() || *letter == '-' || *letter == '+').collect();
    ["PLA+", "PLA-SILK", "PLASILK", "PLA-MATTE", "PLAMATTE", "SILK", "MATTE"].iter().find(|same| upper == **same).map_or(upper, |_| "PLA".to_owned())
}

pub fn is_same_material(wanted: &str, loaded: &str) -> bool {
    !material(wanted).is_empty() && material(wanted) == material(loaded)
}

fn distance(first: [u8; 3], second: [u8; 3]) -> u32 {
    let mean = (u32::from(first[0]) + u32::from(second[0])) / 2;
    let [red, green, blue] = std::array::from_fn(|index| u32::from(first[index].abs_diff(second[index])).pow(2));
    (((512 + mean) * red) >> 8) + 4 * green + (((767 - mean) * blue) >> 8)
}

const FARTHEST_COLOR: u32 = 180 * 180;

pub fn propose(wanted: &[Wanted], rolls: &[Roll]) -> Vec<(Wanted, Option<Pair>)> {
    let mut options: Vec<(u32, bool, usize, usize)> = Vec::new();
    for (tool, wish) in wanted.iter().enumerate() {
        for (place, roll) in rolls.iter().enumerate().filter(|(_, roll)| roll.is_ready) {
            if roll.material.as_deref().is_some_and(|loaded| is_same_material(&wish.material, loaded)) {
                let away = roll.color.map_or(u32::MAX, |color| distance(wish.color, color));
                if away <= FARTHEST_COLOR {
                    options.push((away, roll.place != wish.tool, tool, place));
                }
            }
        }
    }
    options.sort_unstable();
    let mut chosen: Vec<Option<usize>> = vec![None; wanted.len()];
    for (_, _, tool, place) in options {
        if chosen[tool].is_none() && !chosen.contains(&Some(place)) {
            chosen[tool] = Some(place);
        }
    }
    let pair = |wish: &Wanted, place: usize| Pair { tool: wish.tool, color: wish.color, material: wish.material.clone(), place: rolls[place].place, roll_color: rolls[place].color };
    wanted.iter().zip(chosen).map(|(wish, place)| (wish.clone(), place.map(|place| pair(wish, place)))).collect()
}

pub fn check(pairs: &[Pair], wanted: &[Wanted], rolls: &[Roll]) -> Result<(), Reason> {
    let mut tools: Vec<u8> = pairs.iter().map(|pair| pair.tool).collect();
    let mut needed: Vec<u8> = wanted.iter().map(|wish| wish.tool).collect();
    let mut places: Vec<u8> = pairs.iter().map(|pair| pair.place).collect();
    tools.sort_unstable();
    needed.sort_unstable();
    places.sort_unstable();
    if pairs.is_empty() || tools != needed || places.windows(2).any(|two| two[0] == two[1]) || tools.windows(2).any(|two| two[0] == two[1]) {
        return Err(Reason::WrongMapping);
    }
    for pair in pairs {
        let wish = wanted.iter().find(|wish| wish.tool == pair.tool).ok_or(Reason::WrongMapping)?;
        let roll = rolls.iter().find(|roll| roll.place == pair.place).ok_or(Reason::RollNotReady(pair.place))?;
        if !roll.is_ready {
            return Err(Reason::RollNotReady(pair.place));
        }
        if !roll.material.as_deref().is_some_and(|loaded| is_same_material(&wish.material, loaded)) {
            return Err(Reason::RollWrongMaterial(pair.place));
        }
        if roll.color != pair.roll_color {
            return Err(Reason::RollChanged(pair.place));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wish(tool: u8, color: [u8; 3], material: &str) -> Wanted {
        Wanted { tool, color, material: material.to_owned() }
    }

    fn roll(place: u8, color: [u8; 3], material: &str, is_ready: bool) -> Roll {
        Roll { place, is_ready, color: Some(color), material: Some(material.to_owned()) }
    }

    #[test]
    fn the_nearest_ready_roll_of_the_same_material_is_proposed_once() {
        let rolls = [roll(0, [250, 0, 0], "PLA", true), roll(1, [0, 0, 250], "PETG", true), roll(2, [0, 0, 200], "PLA", true), roll(3, [255, 0, 0], "PLA", false)];
        let wanted = [wish(0, [255, 0, 0], "PLA"), wish(1, [0, 0, 255], "PLA"), wish(2, [250, 10, 10], "PLA"), wish(3, [0, 0, 250], "PETG")];
        let places: Vec<Option<u8>> = propose(&wanted, &rolls).into_iter().map(|(_, pair)| pair.map(|pair| pair.place)).collect();
        assert_eq!(places, [Some(0), Some(2), None, Some(1)]);
    }

    #[test]
    fn among_equal_rolls_each_color_keeps_its_own_number() {
        let rolls = [0, 1, 2, 3].map(|place| roll(place, [9; 3], "PLA", true));
        let wanted = [wish(3, [9; 3], "PLA"), wish(1, [9; 3], "PLA")];
        let places: Vec<Option<u8>> = propose(&wanted, &rolls).into_iter().map(|(_, pair)| pair.map(|pair| pair.place)).collect();
        assert_eq!(places, [Some(3), Some(1)]);
    }

    #[test]
    fn a_roll_of_a_clearly_different_color_is_left_for_the_person_to_choose() {
        let place = |wanted: [u8; 3], loaded: [u8; 3]| propose(&[wish(0, wanted, "PLA")], &[roll(1, loaded, "PLA", true)])[0].1.as_ref().map(|pair| pair.place);
        for (wanted, loaded) in [([225, 6, 0], [255, 0, 0]), ([255, 241, 68], [254, 198, 0]), ([20, 20, 20], [0, 0, 0]), ([247, 230, 222], [255, 255, 255])] {
            assert_eq!(place(wanted, loaded), Some(1), "{wanted:?} {loaded:?}");
        }
        for (wanted, loaded) in [([225, 6, 0], [0, 0, 255]), ([255, 255, 255], [0, 0, 0]), ([255, 241, 68], [250, 60, 10]), ([10, 120, 40], [230, 30, 30])] {
            assert_eq!(place(wanted, loaded), None, "{wanted:?} {loaded:?}");
        }
        let unknown = Roll { color: None, ..roll(1, [0; 3], "PLA", true) };
        assert_eq!(propose(&[wish(0, [0; 3], "PLA")], &[unknown])[0].1, None);
    }

    #[test]
    fn a_start_needs_every_color_on_a_ready_roll_that_has_not_changed() {
        let rolls = [roll(0, [1; 3], "PLA", true), roll(1, [2; 3], "PETG", true), roll(2, [3; 3], "PLA", false)];
        let wanted = [wish(0, [1; 3], "PLA")];
        let pair = |tool, place, color| Pair { tool, color: [1; 3], material: "PLA".to_owned(), place, roll_color: Some(color) };
        assert_eq!(check(&[pair(0, 0, [1; 3])], &wanted, &rolls), Ok(()));
        assert_eq!(check(&[], &wanted, &rolls), Err(Reason::WrongMapping));
        assert_eq!(check(&[pair(1, 0, [1; 3])], &wanted, &rolls), Err(Reason::WrongMapping));
        assert_eq!(check(&[pair(0, 0, [1; 3]), pair(1, 1, [2; 3])], &wanted, &rolls), Err(Reason::WrongMapping));
        assert_eq!(check(&[pair(0, 1, [2; 3])], &wanted, &rolls), Err(Reason::RollWrongMaterial(1)));
        assert_eq!(check(&[pair(0, 2, [3; 3])], &wanted, &rolls), Err(Reason::RollNotReady(2)));
        assert_eq!(check(&[pair(0, 3, [3; 3])], &wanted, &rolls), Err(Reason::RollNotReady(3)));
        assert_eq!(check(&[pair(0, 0, [9; 3])], &wanted, &rolls), Err(Reason::RollChanged(0)));
    }
}
