//! Wait-free single-producer / single-consumer (SPSC) triple-buffer mailbox for delivering
//! the latest `DspParams` snapshot to the real-time audio callback without ever overflowing
//! when PipeWire's audio graph is idle or paused.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

const DIRTY_BIT: u8 = 0b100;
const INDEX_MASK: u8 = 0b011;

struct SharedMailbox<T: Copy> {
    slots: [UnsafeCell<T>; 3],
    /// Encodes `(middle_slot_idx & 0b11) | DIRTY_BIT_IF_FRESH`.
    middle: AtomicU8,
}

// SAFETY: At all times `{producer.idx, middle & INDEX_MASK, consumer.idx}` is a strict
// permutation of `{0, 1, 2}`. The producer writes only to `slots[producer.idx]` before
// releasing it into `middle` via `Ordering::AcqRel`, and the consumer reads only from
// `slots[consumer.idx]` after acquiring a published slot from `middle` via `Ordering::AcqRel`.
unsafe impl<T: Copy + Send> Sync for SharedMailbox<T> {}
unsafe impl<T: Copy + Send> Send for SharedMailbox<T> {}

pub struct ParamsWriter<T: Copy + Send> {
    shared: Arc<SharedMailbox<T>>,
    idx: u8,
}

pub struct ParamsReader<T: Copy + Send> {
    shared: Arc<SharedMailbox<T>>,
    idx: u8,
}

/// Creates a wait-free SPSC overwrite-latest triple buffer initialized with `initial`.
pub fn params_mailbox<T: Copy + Send>(initial: T) -> (ParamsWriter<T>, ParamsReader<T>) {
    let shared = Arc::new(SharedMailbox {
        slots: [
            UnsafeCell::new(initial),
            UnsafeCell::new(initial),
            UnsafeCell::new(initial),
        ],
        middle: AtomicU8::new(1),
    });
    (
        ParamsWriter {
            shared: Arc::clone(&shared),
            idx: 0,
        },
        ParamsReader { shared, idx: 2 },
    )
}

impl<T: Copy + Send> ParamsWriter<T> {
    /// Publishes `value` wait-free, overwriting any unread older snapshot. Never fails or blocks.
    #[inline]
    pub fn publish(&mut self, value: T) {
        let slot_idx = usize::from(self.idx);
        // SAFETY: `self.idx` is exclusively owned by this `ParamsWriter` and disjoint from
        // both `middle` and `ParamsReader::idx`.
        unsafe {
            *self.shared.slots[slot_idx].get() = value;
        }
        let prev = self
            .shared
            .middle
            .swap(self.idx | DIRTY_BIT, Ordering::AcqRel);
        self.idx = prev & INDEX_MASK;
    }
}

impl<T: Copy + Send> ParamsReader<T> {
    /// Takes the latest published value if one has arrived since the last call. Strictly wait-free O(1).
    #[inline]
    pub fn take_latest(&mut self) -> Option<T> {
        let mid = self.shared.middle.load(Ordering::Acquire);
        if (mid & DIRTY_BIT) == 0 {
            return None;
        }
        let prev = self.shared.middle.swap(self.idx, Ordering::AcqRel);
        self.idx = prev & INDEX_MASK;
        let slot_idx = usize::from(self.idx);
        // SAFETY: `self.idx` was just acquired via `AcqRel` swap and is now exclusively owned
        // by this `ParamsReader`, establishing happens-before with `ParamsWriter::publish`.
        let value = unsafe { *self.shared.slots[slot_idx].get() };
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::thread;

    use super::*;

    #[test]
    fn overwrite_latest_never_overflows_when_consumer_is_paused() {
        let (mut tx, mut rx) = params_mailbox(0u64);
        assert_eq!(rx.take_latest(), None);

        for i in 1..=10_000u64 {
            tx.publish(i);
        }
        assert_eq!(rx.take_latest(), Some(10_000));
        assert_eq!(rx.take_latest(), None);
    }

    #[test]
    fn concurrent_stress_delivers_monotonic_uncorrupted_snapshots() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        struct Frame(u64, u64);

        let (mut tx, mut rx) = params_mailbox(Frame(0, 0));
        let done = Arc::new(AtomicBool::new(false));
        let done_c = Arc::clone(&done);

        let consumer = thread::spawn(move || {
            let mut last = 0u64;
            while !done_c.load(Ordering::Acquire) {
                if let Some(f) = rx.take_latest() {
                    assert_eq!(f.0, f.1, "torn snapshot detected");
                    assert!(f.0 >= last, "non-monotonic snapshot {} < {}", f.0, last);
                    last = f.0;
                }
            }
            if let Some(f) = rx.take_latest() {
                assert_eq!(f.0, f.1);
                assert!(f.0 >= last);
                last = f.0;
            }
            last
        });

        for i in 1..=100_000u64 {
            tx.publish(Frame(i, i));
        }
        done.store(true, Ordering::Release);
        let final_seen = consumer.join().unwrap();
        assert_eq!(final_seen, 100_000);
    }
}
