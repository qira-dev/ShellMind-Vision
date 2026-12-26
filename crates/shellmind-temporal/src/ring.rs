//! Bounded metadata/delta ring buffer enforcing a hard RAM budget (`m5_05`).

use std::collections::VecDeque;

use shellmind_core::TemporalEvent;

/// Default ring buffer RAM cap (64 MiB; locked `m5_05`: 64-128 MB).
pub const DEFAULT_RING_CAP_BYTES: usize = 64 * 1024 * 1024;

/// Default maximum `EvidenceCrop`s retained per `TemporalEvent` (locked `tmp_32`: 2-4).
pub const MAX_EVIDENCE_CROPS_PER_EVENT: usize = 4;

/// Default `observe_stream_timeline` events cap (locked `tmp_49`: 20-32).
pub const DEFAULT_TIMELINE_EVENTS_CAP: usize = 24;

/// Bounded FIFO ring buffer of [`TemporalEvent`] entries with approximate byte accounting.
#[derive(Debug, Clone)]
pub struct TemporalRingBuffer {
    events: VecDeque<(TemporalEvent, usize)>,
    used_bytes: usize,
    max_bytes: usize,
    max_events: usize,
    next_seq: u64,
}

impl TemporalRingBuffer {
    /// Creates a new bounded ring buffer enforcing both `max_bytes` and `max_events`.
    #[must_use]
    pub fn new(max_bytes: usize, max_events: usize) -> Self {
        Self {
            events: VecDeque::new(),
            used_bytes: 0,
            max_bytes: max_bytes.max(1),
            max_events: max_events.max(1),
            next_seq: 1,
        }
    }

    /// Creates a ring buffer using the locked v5.0 defaults.
    #[must_use]
    pub fn with_defaults() -> Self {
        Self::new(DEFAULT_RING_CAP_BYTES, DEFAULT_TIMELINE_EVENTS_CAP * 16)
    }

    /// Pushes an event, assigning a monotonically increasing `seq` and capping
    /// `evidence_crops` at [`MAX_EVIDENCE_CROPS_PER_EVENT`]. Evicts oldest entries
    /// until both `max_bytes` and `max_events` are satisfied.
    pub fn push(&mut self, mut event: TemporalEvent) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        event.seq = seq;
        if event.evidence_crops.len() > MAX_EVIDENCE_CROPS_PER_EVENT {
            event.evidence_crops.truncate(MAX_EVIDENCE_CROPS_PER_EVENT);
        }

        let est_bytes = estimate_event_bytes(&event);
        while !self.events.is_empty()
            && (self.events.len() >= self.max_events
                || self.used_bytes.saturating_add(est_bytes) > self.max_bytes)
        {
            if let Some((_, evicted_bytes)) = self.events.pop_front() {
                self.used_bytes = self.used_bytes.saturating_sub(evicted_bytes);
            }
        }

        self.used_bytes = self.used_bytes.saturating_add(est_bytes);
        self.events.push_back((event, est_bytes));
        seq
    }

    /// Returns events with `seq > since_seq`, capped at `limit`.
    #[must_use]
    pub fn events_since(&self, since_seq: u64, limit: usize) -> Vec<TemporalEvent> {
        let cap = if limit == 0 {
            DEFAULT_TIMELINE_EVENTS_CAP
        } else {
            limit
        };
        self.events
            .iter()
            .filter(|(ev, _)| ev.seq > since_seq)
            .take(cap)
            .map(|(ev, _)| ev.clone())
            .collect()
    }

    /// Returns the number of currently stored events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Returns `true` when empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Returns approximate RAM usage tracked by the ring buffer.
    #[must_use]
    pub const fn used_bytes(&self) -> usize {
        self.used_bytes
    }
}

fn estimate_event_bytes(ev: &TemporalEvent) -> usize {
    let base = std::mem::size_of::<TemporalEvent>();
    let rects = ev.dirty_rects.len() * std::mem::size_of::<shellmind_core::PhysicalRect>();
    let moves = ev.move_rects.len() * std::mem::size_of::<shellmind_core::MotionVector>();
    let crops = ev.evidence_crops.len() * 256;
    base.saturating_add(ev.summary.len())
        .saturating_add(ev.keyframe_sha256.len())
        .saturating_add(rects)
        .saturating_add(moves)
        .saturating_add(crops)
}

#[cfg(test)]
mod tests {
    use shellmind_core::StabilityState;

    use super::*;

    fn sample_event(summary: &str) -> TemporalEvent {
        TemporalEvent {
            seq: 0,
            start_ns: 1,
            end_ns: 2,
            stability: StabilityState::Settled,
            move_rects: vec![],
            dirty_rects: vec![],
            summary: summary.into(),
            keyframe_sha256: "a".repeat(64),
            evidence_crops: vec![],
        }
    }

    #[test]
    fn ring_buffer_enforces_memory_and_count_caps() {
        let mut ring = TemporalRingBuffer::new(1024, 3);
        let s1 = ring.push(sample_event("first"));
        let s2 = ring.push(sample_event("second"));
        let s3 = ring.push(sample_event("third"));
        let s4 = ring.push(sample_event("fourth"));
        assert_eq!((s1, s2, s3, s4), (1, 2, 3, 4));
        assert!(ring.len() <= 3);
        assert!(ring.used_bytes() <= 1024 || ring.len() == 1);
        let recent = ring.events_since(2, 10);
        assert!(recent.iter().all(|e| e.seq > 2));
        assert_ne!(recent, [] as [TemporalEvent; 0]);
    }
}
