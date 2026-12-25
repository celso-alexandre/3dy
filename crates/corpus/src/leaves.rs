#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Area {
    Whole(u32),
    Split { side: u8, children: Vec<Area> },
}

pub const DEEPEST: usize = 64;

pub fn read(text: &str) -> Option<Area> {
    let mut digits = text.bytes().rev();
    let area = node(&mut digits, 0)?;
    digits.next().is_none().then_some(area)
}

fn digit(digits: &mut impl Iterator<Item = u8>) -> Option<u32> {
    char::from(digits.next()?).to_digit(16)
}

fn node(digits: &mut impl Iterator<Item = u8>, depth: usize) -> Option<Area> {
    if depth > DEEPEST {
        return None;
    }
    let code = digit(digits)?;
    let sides = code & 3;
    if sides > 0 {
        let children = (0..=sides).map(|_| node(digits, depth + 1)).collect::<Option<Vec<_>>>()?;
        return Some(Area::Split { side: (code >> 2) as u8, children });
    }
    let mut state = code >> 2;
    if state == 3 {
        loop {
            let more = digit(digits)?;
            state = state.checked_add(more)?;
            if more < 15 {
                break;
            }
        }
    }
    Some(Area::Whole(state))
}

pub fn write(area: &Area) -> String {
    let mut reversed = String::new();
    append(area, &mut reversed);
    reversed.chars().rev().collect()
}

fn append(area: &Area, reversed: &mut String) {
    let mut push = |value: u32| reversed.push(char::from_digit(value & 15, 16).unwrap_or('0').to_ascii_uppercase());
    match area {
        Area::Whole(state) if *state < 3 => push(state << 2),
        Area::Whole(state) => {
            push(12);
            let mut rest = state - 3;
            while rest >= 15 {
                push(15);
                rest -= 15;
            }
            push(rest);
        }
        Area::Split { side, children } => {
            push(u32::from(*side) << 2 | (children.len() as u32 - 1));
            for child in children {
                append(child, reversed);
            }
        }
    }
}

impl Area {
    pub fn states(&self, visit: &mut impl FnMut(u32)) {
        match self {
            Self::Whole(state) => visit(*state),
            Self::Split { children, .. } => children.iter().for_each(|child| child.states(visit)),
        }
    }

    pub fn resolve(&self, name: &impl Fn(u32) -> String) -> String {
        match self {
            Self::Whole(state) => name(*state),
            Self::Split { side, children } => {
                let children: Vec<String> = children.iter().map(|child| child.resolve(name)).collect();
                if children.iter().all(|child| *child == children[0]) {
                    return children[0].clone();
                }
                format!("({side}:{})", children.join(","))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_examples() {
        for (state, text) in [(1, "4"), (2, "8"), (3, "0C"), (16, "DC"), (17, "EC"), (18, "0FC"), (32, "EFC")] {
            assert_eq!(read(text), Some(Area::Whole(state)));
            assert_eq!(write(&Area::Whole(state)), text);
        }
        for broken in ["", "C", "FC", "4C0", "41", "x"] {
            assert_eq!(read(broken), None, "{broken}");
        }
    }

    #[test]
    fn equal_leaves_resolve_to_one_area() {
        let area = Area::Split { side: 1, children: vec![Area::Whole(1), Area::Whole(4), Area::Whole(0)] };
        assert_eq!(read(&write(&area)), Some(area.clone()));
        assert_eq!(area.resolve(&|state| if state == 4 { "1".into() } else { state.to_string() }), "(1:1,1,0)");
        assert_eq!(area.resolve(&|_| "same".into()), "same");
    }
}
