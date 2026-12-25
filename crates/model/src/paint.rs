use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PaintCode(u32);

impl PaintCode {
    pub const NONE: Self = Self(0);

    pub fn is_none(self) -> bool {
        self == Self::NONE
    }
}

#[derive(Clone, Debug, Default)]
pub struct Paint {
    triangles: Vec<PaintCode>,
    texts: Vec<Box<str>>,
    known: HashMap<Box<str>, PaintCode>,
}

impl Paint {
    pub(crate) fn codes(&self) -> impl ExactSizeIterator<Item = u32> {
        self.triangles.iter().map(|code| code.0)
    }

    pub(crate) fn from_raw(texts: Vec<Box<str>>, codes: Vec<u32>) -> Option<Self> {
        if codes.iter().any(|code| *code as usize > texts.len()) {
            return None;
        }
        let known: HashMap<Box<str>, PaintCode> = texts.iter().zip(1..).map(|(text, code)| (text.clone(), PaintCode(code))).collect();
        Some(Self { triangles: codes.into_iter().map(PaintCode).collect(), known, texts })
    }

    pub fn is_empty(&self) -> bool {
        self.triangles.iter().all(|code| code.is_none())
    }

    pub fn memory(&self) -> usize {
        let texts: usize = self.texts.iter().map(|text| 2 * text.len() + 64).sum();
        self.triangles.capacity() * size_of::<PaintCode>() + texts
    }

    pub fn code(&mut self, text: &str) -> PaintCode {
        if text.is_empty() {
            return PaintCode::NONE;
        }
        if let Some(code) = self.known.get(text) {
            return *code;
        }
        self.texts.push(text.into());
        let code = PaintCode(u32::try_from(self.texts.len()).expect("fewer than 2^32 distinct paint texts"));
        self.known.insert(text.into(), code);
        code
    }

    pub fn set(&mut self, triangle: usize, text: &str) {
        let code = self.code(text);
        if self.triangles.len() <= triangle {
            if code.is_none() {
                return;
            }
            self.triangles.resize(triangle + 1, PaintCode::NONE);
        }
        self.triangles[triangle] = code;
    }

    pub fn get(&self, triangle: usize) -> &str {
        self.triangles.get(triangle).map_or("", |code| self.text(*code))
    }

    pub fn position(&self, triangle: usize) -> usize {
        self.triangles.get(triangle).map_or(0, |code| code.0 as usize)
    }

    pub fn text(&self, code: PaintCode) -> &str {
        match code.0 {
            0 => "",
            position => &self.texts[position as usize - 1],
        }
    }

    pub fn texts(&self) -> impl Iterator<Item = &str> {
        self.texts.iter().map(AsRef::as_ref)
    }

    pub fn used_texts(&self) -> impl Iterator<Item = &str> {
        let mut used = vec![false; self.texts.len()];
        for code in self.triangles.iter().filter(|code| !code.is_none()) {
            used[code.0 as usize - 1] = true;
        }
        self.texts.iter().zip(used).filter(|(_, used)| *used).map(|(text, _)| text.as_ref())
    }

    pub fn replace_texts<Error>(&self, mut replace: impl FnMut(&str) -> Result<String, Error>) -> Result<Self, Error> {
        let mut result = Self::default();
        let mut codes = vec![None; self.texts.len()];
        let mut triangles = Vec::with_capacity(self.triangles.len());
        for code in &self.triangles {
            let position = code.0 as usize;
            triangles.push(match position.checked_sub(1).map(|index| codes[index]) {
                None => PaintCode::NONE,
                Some(Some(known)) => known,
                Some(None) => {
                    let new = result.code(&replace(self.text(*code))?);
                    codes[position - 1] = Some(new);
                    new
                }
            });
        }
        result.triangles = triangles;
        Ok(result)
    }

    pub fn painted(&self) -> impl Iterator<Item = (usize, &str)> {
        self.triangles
            .iter()
            .enumerate()
            .filter(|(_, code)| !code.is_none())
            .map(|(triangle, code)| (triangle, self.text(*code)))
    }
}

impl PartialEq for Paint {
    fn eq(&self, other: &Self) -> bool {
        self.painted().eq(other.painted())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equality_ignores_interning_order() {
        let (mut first, mut second) = (Paint::default(), Paint::default());
        first.set(0, "4");
        first.set(5, "0C");
        second.set(5, "0C");
        second.set(0, "4");
        assert_eq!(first, second);
        second.set(5, "");
        assert_ne!(first, second);
        assert_eq!(second.get(5), "");
        assert_eq!(second.get(999), "");
    }

    #[test]
    fn replacing_texts_equals_setting_every_triangle() {
        let (mut paint, mut wanted) = (Paint::default(), Paint::default());
        for triangle in 0..60 {
            let text = ["", "4", "8", "0C", "1C"][triangle * 7 % 5];
            paint.set(triangle, text);
            wanted.set(triangle, ["", "4", "4", "0C", ""][triangle * 7 % 5]);
        }
        let new = |text: &str| match text {
            "8" => Ok("4".to_owned()),
            "1C" => Ok(String::new()),
            other => Ok::<_, ()>(other.to_owned()),
        };
        let replaced = paint.replace_texts(new).expect("replaced");
        assert_eq!(replaced, wanted);
        assert_eq!(replaced.used_texts().count(), 2);
        assert_eq!(paint.replace_texts(|text| if text == "0C" { Err("no") } else { Ok(text.to_owned()) }).err(), Some("no"));
    }
}
