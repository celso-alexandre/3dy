use std::time::Instant;

use crate::engine::Progress;

const SLOWNESS: f64 = 20.0;
const LAST: f64 = 98.0;
const STAGES: [(i32, f64); 9] = [
    (5, 20.0),
    (15, 32.0),
    (25, 40.0),
    (35, 50.0),
    (50, 60.0),
    (60, 78.0),
    (70, 82.0),
    (75, 85.0),
    (80, 97.0),
];

pub(crate) struct Pace {
    value: f64,
    target: f64,
    told: u8,
    layer: Option<u32>,
    moved: Instant,
}

impl Pace {
    pub fn new(now: Instant) -> Self {
        Self { value: 0.0, target: STAGES[0].1, told: 0, layer: None, moved: now }
    }

    pub fn stage(&mut self, percent: Option<u8>, layer: Option<u32>) {
        if let Some(percent) = percent {
            let stage = STAGES.iter().rev().find(|(start, _)| i32::from(percent) >= *start);
            self.target = stage.map_or(STAGES[0].1, |(_, target)| *target);
        }
        self.layer = layer.or(self.layer);
    }

    pub fn step(&mut self, now: Instant) -> Option<Progress> {
        let seconds = now.saturating_duration_since(self.moved).as_secs_f64();
        self.moved = now;
        let target = if self.target > self.value + 1.0 { self.target } else { self.value + (LAST - self.value) * 0.25 };
        let slowness = if self.target > self.value + 1.0 { SLOWNESS } else { SLOWNESS * 3.0 };
        self.value += (target - self.value) * (1.0 - (-seconds / slowness).exp());
        let behind = STAGES.iter().rev().find(|(_, end)| *end < self.target).map_or(0.0, |(_, end)| *end);
        self.value = self.value.max(behind);
        let percent = self.value as u8;
        (percent > self.told).then(|| {
            self.told = percent;
            Progress::Slicing { percent, layer: self.layer }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_long_stage_keeps_moving_and_never_goes_back() {
        let start = Instant::now();
        let mut pace = Pace::new(start);
        pace.stage(Some(15), None);
        let mut seen = Vec::new();
        for second in 1..=600 {
            if second == 30 {
                pace.stage(Some(5), None);
            }
            if let Some(Progress::Slicing { percent, .. }) = pace.step(start + Duration::from_secs(second)) {
                seen.push((second, percent));
            }
        }
        assert!(seen.windows(2).all(|pair| pair[1].1 > pair[0].1 && pair[1].0 - pair[0].0 <= 60), "{seen:?}");
        assert!(seen.last().is_some_and(|(second, percent)| *second > 400 && *percent < 98), "{seen:?}");
        pace.stage(Some(80), Some(7));
        let next = pace.step(start + Duration::from_secs(601));
        assert!(next.is_none_or(|next| matches!(next, Progress::Slicing { percent, .. } if percent >= 85)));
    }
}
