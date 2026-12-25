use super::*;
use crate::random::Random;

const ORCA_TABLE: [&str; 33] = [
    "0", "4", "8", "0C", "1C", "2C", "3C", "4C", "5C", "6C", "7C", "8C", "9C", "AC", "BC", "CC",
    "DC", "EC", "0FC", "1FC", "2FC", "3FC", "4FC", "5FC", "6FC", "7FC", "8FC", "9FC", "AFC", "BFC",
    "CFC", "DFC", "EFC",
];

fn random_tree(random: &mut Random, maximum_nodes: usize) -> Tree {
    let mut nodes = Vec::new();
    let mut open = OpenNodes::new();
    while !open.is_complete() {
        if nodes.len() < maximum_nodes && open.depth < MAXIMUM_DEPTH && random.below(5) < 2 {
            let children = 2 + random.below(3) as u8;
            let special_side = random.below(if children == 4 { 4 } else { 3 }) as u8;
            open.split(children).unwrap();
            nodes.push(Node::Split {
                children,
                special_side,
            });
        } else {
            open.leaf();
            nodes.push(Node::Leaf(
                random.below(usize::from(MAXIMUM_STATE) + 1) as u8
            ));
        }
    }
    Tree::from_nodes(nodes).unwrap()
}

fn permutation(random: &mut Random) -> [u8; 97] {
    let mut map: [u8; 97] = std::array::from_fn(|state| state as u8);
    for position in (2..=96).rev() {
        map.swap(position, 1 + random.below(position));
    }
    map
}

#[test]
fn matches_the_orca_table() {
    for (state, text) in ORCA_TABLE.iter().enumerate() {
        let state = state as u8;
        assert_eq!(decode(text).unwrap(), Tree::leaf(state).unwrap());
        assert_eq!(encode(&Tree::leaf(state).unwrap()), *text);
        assert_eq!(states(text).unwrap(), BTreeSet::from([state]));
    }
}

#[test]
fn every_single_leaf_renumbers_to_every_other() {
    for from in 1..=MAXIMUM_STATE {
        let text = encode(&Tree::leaf(from).unwrap());
        for to in 1..=MAXIMUM_STATE {
            assert_eq!(
                renumber(&text, |_| to).unwrap(),
                encode(&Tree::leaf(to).unwrap())
            );
        }
    }
}

#[test]
fn fast_path_agrees_with_the_general_walk() {
    for length in 1..=4u32 {
        for number in 0..16usize.pow(length) {
            let text = format!("{number:0width$X}", width = length as usize);
            let mut nodes = Vec::new();
            let walked = walk(text.as_bytes(), |node| {
                nodes.push(node);
                Ok(())
            });
            assert_eq!(decode(&text), walked.map(|()| Tree { nodes }), "{text}");
        }
    }
}

#[test]
fn empty_text_is_unpainted() {
    assert_eq!(decode("").unwrap(), Tree::default());
    assert_eq!(encode(&Tree::default()), "");
    assert_eq!(renumber("", |_| 9).unwrap(), "");
    assert_eq!(states("").unwrap(), BTreeSet::from([0]));
}

#[test]
fn unpainted_never_reaches_the_map() {
    assert_eq!(renumber("0", |_| 9).unwrap(), "0");
    assert_eq!(renumber("041", |state| state + 1).unwrap(), "081");
}

#[test]
fn rejects_maps_that_lose_paint() {
    assert_eq!(
        renumber("4", |_| 0),
        Err(PaintError::PaintedBecameUnpainted)
    );
    assert_eq!(renumber("4", |_| 97), Err(PaintError::StateTooLarge));
    assert_eq!(
        renumber("441", |_| 0),
        Err(PaintError::PaintedBecameUnpainted)
    );
}

#[test]
fn rejects_malformed_text() {
    for (text, error) in [
        ("4C0", PaintError::TrailingDigits),
        ("00", PaintError::TrailingDigits),
        ("C", PaintError::Truncated),
        ("FC", PaintError::Truncated),
        ("41", PaintError::Truncated),
        ("xC", PaintError::NotHexadecimal),
        ("c", PaintError::NotHexadecimal),
        ("4 ", PaintError::NotHexadecimal),
        ("é", PaintError::NotHexadecimal),
        ("44D", PaintError::InvalidSpecialSide),
        ("4FFFFFFC", PaintError::StateTooLarge),
        ("FFFFFFFFFFFFFFFFFFFFFFFC", PaintError::StateTooLarge),
    ] {
        assert_eq!(decode(text).unwrap_err(), error, "{text}");
        assert_eq!(states(text).unwrap_err(), error, "{text}");
        assert_eq!(renumber(text, |state| state).unwrap_err(), error, "{text}");
    }
    assert_eq!(states("3FFFFFFC").unwrap(), BTreeSet::from([96]));
}

#[test]
fn depth_is_limited() {
    let nested = |depth: usize| "0".repeat(depth + 1) + &"1".repeat(depth);
    assert!(decode(&nested(MAXIMUM_DEPTH)).is_ok());
    assert_eq!(decode(&nested(MAXIMUM_DEPTH + 1)), Err(PaintError::TooDeep));
    assert_eq!(decode(&"1".repeat(20_000_000)), Err(PaintError::TooDeep));
}

#[test]
fn trees_are_validated() {
    let split = Node::Split {
        children: 2,
        special_side: 0,
    };
    assert_eq!(Tree::from_nodes(vec![split]), Err(PaintError::Truncated));
    assert_eq!(
        Tree::from_nodes(vec![Node::Leaf(97)]),
        Err(PaintError::StateTooLarge)
    );
    assert_eq!(
        Tree::from_nodes(vec![Node::Leaf(1); 2]),
        Err(PaintError::TrailingDigits)
    );
    for (children, special_side, error) in [
        (1, 0, PaintError::InvalidChildCount),
        (5, 0, PaintError::InvalidChildCount),
        (2, 3, PaintError::InvalidSpecialSide),
    ] {
        assert_eq!(
            Tree::from_nodes(vec![Node::Split {
                children,
                special_side
            }]),
            Err(error)
        );
    }
}

#[test]
fn random_trees_survive_every_operation() {
    let mut random = Random::new(1);
    for round in 0..200_000 {
        let maximum_nodes = if round % 1000 == 0 { 5000 } else { 40 };
        let tree = random_tree(&mut random, maximum_nodes);
        let text = encode(&tree);
        assert_eq!(decode(&text).unwrap(), tree);
        assert_eq!(states(&text).unwrap(), tree.states());

        let map = permutation(&mut random);
        let mut inverse = [0u8; 97];
        for (from, to) in map.iter().enumerate() {
            inverse[usize::from(*to)] = from as u8;
        }
        let renumbered = renumber(&text, |state| map[usize::from(state)]).unwrap();
        let expected = tree
            .nodes()
            .iter()
            .map(|node| match *node {
                Node::Leaf(state) => Node::Leaf(map[usize::from(state)]),
                split => split,
            })
            .collect();
        assert_eq!(
            decode(&renumbered).unwrap(),
            Tree::from_nodes(expected).unwrap()
        );
        assert_eq!(
            renumber(&renumbered, |state| inverse[usize::from(state)]).unwrap(),
            text
        );
    }
}

#[test]
fn random_text_never_panics_and_accepted_text_is_canonical() {
    let mut random = Random::new(2);
    let mut accepted = 0;
    for round in 0..500_000 {
        let mut text = if round % 2 == 0 {
            encode(&random_tree(&mut random, 20)).into_bytes()
        } else {
            (0..random.below(30))
                .map(|_| DIGITS[random.below(16)])
                .collect()
        };
        for _ in 0..random.below(3) {
            let position = random.below(text.len() + 1);
            match random.below(3) {
                0 => text.truncate(position),
                1 => text.insert(position, DIGITS[random.below(16)]),
                _ => {
                    if let Some(digit) = text.get_mut(position) {
                        *digit = random.below(128) as u8;
                    }
                }
            }
        }
        let text = String::from_utf8(text).unwrap();
        let tree = decode(&text);
        assert_eq!(
            states(&text),
            tree.as_ref().map(Tree::states).map_err(|error| *error)
        );
        assert_eq!(
            renumber(&text, |state| state),
            tree.as_ref().map(encode).map_err(|error| *error)
        );
        if let Ok(tree) = tree {
            assert_eq!(encode(&tree), text);
            assert_eq!(Tree::from_nodes(tree.nodes().to_vec()).unwrap(), tree);
            accepted += 1;
        }
    }
    assert!(accepted > 50_000);
}
