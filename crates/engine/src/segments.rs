//! Dynamic segmentation: a free connection takes half of the largest remaining segment.

/// Byte range `[start, end)`; bytes before `pos` are already on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub start: u64,
    pub pos: u64,
    pub end: u64,
}

#[derive(Debug)]
struct Slot {
    seg: Segment,
    active: bool,
}

#[derive(Debug)]
pub struct SegmentMap {
    slots: Vec<Slot>,
    min_split: u64,
}

impl SegmentMap {
    pub fn new(segs: Vec<Segment>, min_split: u64) -> Self {
        let slots = segs.into_iter().map(|seg| Slot { seg, active: false }).collect();
        Self { slots, min_split: min_split.max(1) }
    }

    /// Claims work: an unfinished idle segment first, otherwise half of the largest active one.
    pub fn claim(&mut self) -> Option<usize> {
        if let Some(i) = self.slots.iter().position(|s| !s.active && s.seg.pos < s.seg.end) {
            self.slots[i].active = true;
            return Some(i);
        }
        let i = (0..self.slots.len()).max_by_key(|&i| self.slots[i].seg.end - self.slots[i].seg.pos)?;
        let seg = &mut self.slots[i].seg;
        let left = seg.end - seg.pos;
        if left < self.min_split.saturating_mul(2) {
            return None;
        }
        let mid = seg.pos + left / 2;
        let new = Segment { start: mid, pos: mid, end: seg.end };
        seg.end = mid;
        self.slots.push(Slot { seg: new, active: true });
        Some(self.slots.len() - 1)
    }

    pub fn get(&self, i: usize) -> &Segment {
        &self.slots[i].seg
    }

    /// Records `n` written bytes. Returns true once the segment is complete.
    /// The end may have moved closer since the write began, so the position is clamped.
    pub fn advance(&mut self, i: usize, n: u64) -> bool {
        let seg = &mut self.slots[i].seg;
        seg.pos = (seg.pos + n).min(seg.end);
        seg.pos == seg.end
    }

    pub fn release(&mut self, i: usize) {
        self.slots[i].active = false;
    }

    pub fn done_bytes(&self) -> u64 {
        self.slots.iter().map(|s| s.seg.pos - s.seg.start).sum()
    }

    pub fn is_complete(&self) -> bool {
        self.slots.iter().all(|s| s.seg.pos == s.seg.end)
    }

    pub fn snapshot(&self) -> Vec<Segment> {
        self.slots.iter().map(|s| s.seg.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_connection_halves_largest_segment() {
        let mut m = SegmentMap::new(vec![Segment { start: 0, pos: 0, end: 1000 }], 10);
        assert_eq!(m.claim(), Some(0));
        assert_eq!(m.claim(), Some(1));
        assert_eq!(m.snapshot()[0], Segment { start: 0, pos: 0, end: 500 });
        assert_eq!(m.snapshot()[1], Segment { start: 500, pos: 500, end: 1000 });
        m.advance(0, 400);
        assert_eq!(m.claim(), Some(2));
        assert_eq!(m.get(1).end, 750);
    }

    #[test]
    fn small_remainders_are_not_split_and_released_work_is_reclaimed() {
        let mut m = SegmentMap::new(vec![Segment { start: 0, pos: 0, end: 19 }], 10);
        assert_eq!(m.claim(), Some(0));
        assert_eq!(m.claim(), None);
        m.release(0);
        assert_eq!(m.claim(), Some(0));
        assert!(m.advance(0, 100));
        assert_eq!(m.done_bytes(), 19);
    }
}
