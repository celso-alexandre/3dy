use std::collections::BTreeSet;
use std::fmt;

pub const MAXIMUM_STATE: u8 = 96;
pub const MAXIMUM_DEPTH: usize = 64;

const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
const EXTENDED_LEAF: u8 = 0b1100;
const FIRST_EXTENDED_STATE: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaintError {
    NotHexadecimal,
    Truncated,
    TrailingDigits,
    InvalidSpecialSide,
    InvalidChildCount,
    StateTooLarge,
    TooDeep,
    PaintedBecameUnpainted,
}

impl fmt::Display for PaintError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotHexadecimal => {
                "paint contains a character that is not an uppercase hexadecimal digit"
            }
            Self::Truncated => "paint ends before its tree is complete",
            Self::TrailingDigits => "paint has digits after its tree is complete",
            Self::InvalidSpecialSide => "paint has a split with an invalid special side",
            Self::InvalidChildCount => "a split must have 2, 3 or 4 children",
            Self::StateTooLarge => "paint uses a color above the supported maximum",
            Self::TooDeep => "paint is split too many times",
            Self::PaintedBecameUnpainted => "a painted color was mapped to unpainted",
        })
    }
}

impl std::error::Error for PaintError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Node {
    Split { children: u8, special_side: u8 },
    Leaf(u8),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    pub fn leaf(state: u8) -> Result<Self, PaintError> {
        Self::from_nodes(vec![Node::Leaf(state)])
    }

    pub fn from_nodes(nodes: Vec<Node>) -> Result<Self, PaintError> {
        if nodes.is_empty() {
            return Ok(Self::default());
        }
        let mut open = OpenNodes::new();
        for node in &nodes {
            if open.is_complete() {
                return Err(PaintError::TrailingDigits);
            }
            match *node {
                Node::Split {
                    children,
                    special_side,
                } => {
                    if !(2..=4).contains(&children) {
                        return Err(PaintError::InvalidChildCount);
                    }
                    if !valid_special_side(children, special_side) {
                        return Err(PaintError::InvalidSpecialSide);
                    }
                    open.split(children)?;
                }
                Node::Leaf(state) => {
                    if state > MAXIMUM_STATE {
                        return Err(PaintError::StateTooLarge);
                    }
                    open.leaf();
                }
            }
        }
        if !open.is_complete() {
            return Err(PaintError::Truncated);
        }
        Ok(Self { nodes })
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn states(&self) -> BTreeSet<u8> {
        if self.nodes.is_empty() {
            return BTreeSet::from([0]);
        }
        self.nodes
            .iter()
            .filter_map(|node| match node {
                Node::Leaf(state) => Some(*state),
                Node::Split { .. } => None,
            })
            .collect()
    }
}

pub fn decode(text: &str) -> Result<Tree, PaintError> {
    if text.is_empty() {
        return Ok(Tree::default());
    }
    if let Some(state) = single_leaf(text.as_bytes())? {
        return Ok(Tree {
            nodes: vec![Node::Leaf(state)],
        });
    }
    let mut nodes = Vec::new();
    walk(text.as_bytes(), |node| {
        nodes.push(node);
        Ok(())
    })?;
    Ok(Tree { nodes })
}

pub fn encode(tree: &Tree) -> String {
    let mut digits = ReversedDigits::with_capacity(tree.nodes.len() * 2);
    for node in &tree.nodes {
        digits.push(*node);
    }
    digits.finish()
}

pub fn renumber(text: &str, map: impl Fn(u8) -> u8) -> Result<String, PaintError> {
    if text.is_empty() {
        return Ok(String::new());
    }
    if let Some(state) = single_leaf(text.as_bytes())? {
        let mut digits = ReversedDigits::with_capacity(3);
        digits.push(Node::Leaf(mapped(state, &map)?));
        return Ok(digits.finish());
    }
    let mut digits = ReversedDigits::with_capacity(text.len() * 2);
    walk(text.as_bytes(), |node| {
        digits.push(match node {
            Node::Leaf(state) => Node::Leaf(mapped(state, &map)?),
            split => split,
        });
        Ok(())
    })?;
    Ok(digits.finish())
}

pub fn states(text: &str) -> Result<BTreeSet<u8>, PaintError> {
    if text.is_empty() {
        return Ok(BTreeSet::from([0]));
    }
    if let Some(state) = single_leaf(text.as_bytes())? {
        return Ok(BTreeSet::from([state]));
    }
    let mut seen = 0u128;
    walk(text.as_bytes(), |node| {
        if let Node::Leaf(state) = node {
            seen |= 1 << state;
        }
        Ok(())
    })?;
    Ok((0..=MAXIMUM_STATE)
        .filter(|state| seen >> state & 1 == 1)
        .collect())
}

fn mapped(state: u8, map: &impl Fn(u8) -> u8) -> Result<u8, PaintError> {
    if state == 0 {
        return Ok(0);
    }
    match map(state) {
        0 => Err(PaintError::PaintedBecameUnpainted),
        target if target > MAXIMUM_STATE => Err(PaintError::StateTooLarge),
        target => Ok(target),
    }
}

fn single_leaf(text: &[u8]) -> Result<Option<u8>, PaintError> {
    match *text {
        [b'0'] => Ok(Some(0)),
        [b'4'] => Ok(Some(1)),
        [b'8'] => Ok(Some(2)),
        [digit, b'C'] => match digit_value(digit)? {
            15 => Err(PaintError::Truncated),
            value => Ok(Some(value + FIRST_EXTENDED_STATE)),
        },
        _ => Ok(None),
    }
}

fn walk(
    text: &[u8],
    mut visit: impl FnMut(Node) -> Result<(), PaintError>,
) -> Result<(), PaintError> {
    let mut digits = text.iter().rev();
    let mut next = || {
        digits
            .next()
            .ok_or(PaintError::Truncated)
            .and_then(|digit| digit_value(*digit))
    };
    let mut open = OpenNodes::new();
    while !open.is_complete() {
        let code = next()?;
        let (split, high) = (code & 0b11, code >> 2);
        if split != 0 {
            let children = split + 1;
            if !valid_special_side(children, high) {
                return Err(PaintError::InvalidSpecialSide);
            }
            open.split(children)?;
            visit(Node::Split {
                children,
                special_side: high,
            })?;
            continue;
        }
        let mut state = high;
        if code == EXTENDED_LEAF {
            loop {
                let digit = next()?;
                state += digit;
                if state > MAXIMUM_STATE {
                    return Err(PaintError::StateTooLarge);
                }
                if digit != 15 {
                    break;
                }
            }
        }
        open.leaf();
        visit(Node::Leaf(state))?;
    }
    if digits.next().is_some() {
        return Err(PaintError::TrailingDigits);
    }
    Ok(())
}

fn valid_special_side(children: u8, special_side: u8) -> bool {
    special_side < 3 || (children == 4 && special_side == 3)
}

fn digit_value(digit: u8) -> Result<u8, PaintError> {
    match digit {
        b'0'..=b'9' => Ok(digit - b'0'),
        b'A'..=b'F' => Ok(digit - b'A' + 10),
        _ => Err(PaintError::NotHexadecimal),
    }
}

struct OpenNodes {
    remaining: [u8; MAXIMUM_DEPTH + 1],
    depth: usize,
    complete: bool,
}

impl OpenNodes {
    fn new() -> Self {
        let mut remaining = [0; MAXIMUM_DEPTH + 1];
        remaining[0] = 1;
        Self {
            remaining,
            depth: 0,
            complete: false,
        }
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn split(&mut self, children: u8) -> Result<(), PaintError> {
        if self.depth == MAXIMUM_DEPTH {
            return Err(PaintError::TooDeep);
        }
        self.remaining[self.depth] -= 1;
        self.depth += 1;
        self.remaining[self.depth] = children;
        Ok(())
    }

    fn leaf(&mut self) {
        self.remaining[self.depth] -= 1;
        while self.remaining[self.depth] == 0 {
            if self.depth == 0 {
                self.complete = true;
                return;
            }
            self.depth -= 1;
        }
    }
}

struct ReversedDigits {
    text: Vec<u8>,
}

impl ReversedDigits {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            text: Vec::with_capacity(capacity),
        }
    }

    fn push(&mut self, node: Node) {
        match node {
            Node::Split {
                children,
                special_side,
            } => self.digit(special_side << 2 | (children - 1)),
            Node::Leaf(state) if state < FIRST_EXTENDED_STATE => self.digit(state << 2),
            Node::Leaf(state) => {
                self.digit(EXTENDED_LEAF);
                let mut rest = state - FIRST_EXTENDED_STATE;
                while rest >= 15 {
                    self.digit(15);
                    rest -= 15;
                }
                self.digit(rest);
            }
        }
    }

    fn digit(&mut self, value: u8) {
        self.text.push(DIGITS[usize::from(value & 0b1111)]);
    }

    fn finish(self) -> String {
        self.text
            .iter()
            .rev()
            .map(|digit| char::from(*digit))
            .collect()
    }
}

#[cfg(test)]
mod tests;
