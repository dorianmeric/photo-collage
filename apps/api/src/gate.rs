//! Gates that bound what concurrent requests are allowed to cost.
//!
//! # Why
//! Rendering is the expensive part: one A4 page at 300 PPI holds ~26 MB of pixels, the encoder needs
//! a second copy, and every photo is decoded into memory first. Actix's blocking pool happily runs
//! hundreds of those in parallel, so a handful of simultaneous requests could exhaust the machine
//! without any single request being unreasonable. Two gates keep that in check:
//!
//! * [`RenderGate`] caps how many collages are rendered at once (a queue in front of the CPU).
//! * [`UploadBudget`] caps how many bytes of not-yet-rendered uploads the process is holding, which
//!   is memory that is committed *before* a request ever reaches the render gate.
//!
//! # How
//! A mutex plus a condition variable, and one atomic counter — blocking is fine because a render
//! slot is only ever acquired inside `spawn_blocking`, where the thread is expected to block anyway.
//! A request that cannot get what it needs within its budget is answered with `503` rather than
//! queued forever.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Caps the number of concurrent renders. Shared by every worker thread through an `Arc`.
#[derive(Debug)]
pub struct RenderGate {
    limit: usize,
    active: Mutex<usize>,
    freed: Condvar,
}

impl RenderGate {
    /// A gate that lets `limit` renders run at once (at least one).
    pub fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            active: Mutex::new(0),
            freed: Condvar::new(),
        }
    }

    /// How many renders may run at the same time.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// How many renders are running right now (used by tests and log lines).
    pub fn in_flight(&self) -> usize {
        *self.lock()
    }

    /// Take a render slot, waiting at most `wait` for one to come free.
    ///
    /// # Output
    /// The slot (released when it is dropped), or `None` when the wait expired.
    pub fn acquire(&self, wait: Duration) -> Option<RenderSlot<'_>> {
        let mut active = self.lock();
        let deadline = Instant::now() + wait;
        while *active >= self.limit {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (guard, _) = self
                .freed
                .wait_timeout(active, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            active = guard;
        }
        *active += 1;
        Some(RenderSlot { gate: self })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, usize> {
        // A panic in a render must not disable the gate for every later request.
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// One occupied render slot; dropping it lets the next waiter in.
#[derive(Debug)]
pub struct RenderSlot<'a> {
    gate: &'a RenderGate,
}

impl Drop for RenderSlot<'_> {
    fn drop(&mut self) {
        {
            let mut active = self.gate.lock();
            *active = active.saturating_sub(1);
        }
        self.gate.freed.notify_one();
    }
}

/// How many bytes of *not yet rendered* upload the process may hold across all requests.
///
/// # Why
/// Every request buffers its photos before any cheap check can run, so the render gate alone does
/// not bound memory: a hundred simultaneous 64 MB uploads would be 6 GB of `Vec<u8>` waiting their
/// turn. This budget is reserved as the bytes arrive and released when the request is finished, so
/// the process holds a bounded amount of upload no matter how many connections arrive.
#[derive(Debug)]
pub struct UploadBudget {
    limit: u64,
    used: AtomicU64,
}

impl UploadBudget {
    /// A budget of `limit` bytes (at least one).
    pub fn new(limit: u64) -> Self {
        Self {
            limit: limit.max(1),
            used: AtomicU64::new(0),
        }
    }

    /// The total the budget allows, in bytes.
    pub fn limit(&self) -> u64 {
        self.limit
    }

    /// Bytes currently reserved by in-flight requests.
    pub fn in_use(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    /// Take `bytes` from the budget, or return `false` when it is exhausted.
    fn reserve(&self, bytes: u64) -> bool {
        let mut current = self.used.load(Ordering::Relaxed);
        loop {
            let next = current.saturating_add(bytes);
            if next > self.limit {
                return false;
            }
            match self.used.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }

    /// Give `bytes` back; saturating, so a double release cannot wrap the counter.
    // `fetch_update` is the name this MSRV (1.88) has; newer compilers suggest `try_update`.
    #[allow(deprecated)]
    fn release(&self, bytes: u64) {
        let _ = self
            .used
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |used| {
                Some(used.saturating_sub(bytes))
            });
    }
}

/// A request's share of the [`UploadBudget`]; releases itself when the upload is dropped.
///
/// # How to use
/// Grown chunk by chunk while the body is read, then moved into the parsed request so the bytes stay
/// counted for as long as the photos are in memory.
#[derive(Debug, Default)]
pub struct UploadReservation {
    budget: Option<Arc<UploadBudget>>,
    bytes: u64,
}

impl UploadReservation {
    /// A reservation against `budget`.
    pub fn new(budget: Arc<UploadBudget>) -> Self {
        Self {
            budget: Some(budget),
            bytes: 0,
        }
    }

    /// Reserve room for `bytes` more.
    ///
    /// # Output
    /// `true` when the budget had room (and the bytes are now counted), `false` when the server is
    /// already holding as much upload as it will.
    pub fn grow(&mut self, bytes: u64) -> bool {
        let Some(budget) = &self.budget else {
            return true;
        };
        if !budget.reserve(bytes) {
            return false;
        }
        self.bytes = self.bytes.saturating_add(bytes);
        true
    }

    /// How many bytes this reservation holds.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for UploadReservation {
    fn drop(&mut self) {
        if let Some(budget) = &self.budget {
            budget.release(self.bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Only `limit` renders may hold a slot at once, and a released slot lets the next one in.
    #[test]
    fn the_gate_limits_concurrency() {
        let gate = RenderGate::new(2);
        let first = gate.acquire(Duration::from_millis(0)).expect("first slot");
        let second = gate.acquire(Duration::from_millis(0)).expect("second slot");
        assert_eq!(gate.in_flight(), 2);

        // A third caller waits and gives up rather than queueing forever.
        assert!(gate.acquire(Duration::from_millis(20)).is_none());
        assert_eq!(
            gate.in_flight(),
            2,
            "a refused request must not take a slot"
        );

        drop(first);
        assert_eq!(gate.in_flight(), 1);
        let third = gate
            .acquire(Duration::from_millis(200))
            .expect("a freed slot must be reusable");
        assert_eq!(gate.in_flight(), 2);

        drop(second);
        drop(third);
        assert_eq!(gate.in_flight(), 0, "every slot must be returned");
    }

    /// A zero limit still means "one at a time" — the gate must never deadlock.
    #[test]
    fn a_zero_limit_still_admits_one_render() {
        let gate = RenderGate::new(0);
        assert_eq!(gate.limit(), 1);
        let slot = gate.acquire(Duration::from_millis(0)).expect("one slot");
        assert!(gate.acquire(Duration::from_millis(10)).is_none());
        drop(slot);
        assert_eq!(gate.in_flight(), 0);
    }

    /// Releasing a slot wakes a waiter without letting it past the limit.
    #[test]
    fn a_waiter_is_woken_by_a_release() {
        let gate = RenderGate::new(1);
        let held = gate
            .acquire(Duration::from_millis(0))
            .expect("the only slot");
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let got = gate.acquire(Duration::from_secs(5)).is_some();
                sender.send(got).unwrap();
            });
            std::thread::sleep(Duration::from_millis(50));
            drop(held);
        });
        assert!(
            receiver.recv().unwrap(),
            "the waiter should have got the slot"
        );
        assert_eq!(gate.in_flight(), 0);
    }

    /// The upload budget refuses to over-commit and gives everything back on drop.
    #[test]
    fn the_upload_budget_is_enforced_and_released() {
        let budget = Arc::new(UploadBudget::new(1000));
        let mut first = UploadReservation::new(budget.clone());
        assert!(first.grow(600));
        assert_eq!(first.bytes(), 600);
        assert_eq!(budget.in_use(), 600);

        let mut second = UploadReservation::new(budget.clone());
        assert!(second.grow(400), "600 + 400 exactly fills the budget");
        assert!(!second.grow(1), "the budget must not be exceeded");
        assert_eq!(budget.in_use(), 1000);

        let mut third = UploadReservation::new(budget.clone());
        assert!(!third.grow(1), "a full budget admits nobody");

        drop(first);
        assert_eq!(budget.in_use(), 400, "only the second reservation is left");
        assert!(third.grow(300), "freed bytes are reusable");

        drop(second);
        drop(third);
        assert_eq!(budget.in_use(), 0, "every byte must be returned");
    }

    /// Growing in small chunks (as a body arrives) counts each chunk once.
    #[test]
    fn a_reservation_grows_in_chunks() {
        let budget = Arc::new(UploadBudget::new(10));
        let mut reservation = UploadReservation::new(budget.clone());
        for _ in 0..10 {
            assert!(reservation.grow(1));
        }
        assert!(!reservation.grow(1));
        assert_eq!(budget.in_use(), 10);
        assert_eq!(reservation.bytes(), 10);
        drop(reservation);
        assert_eq!(budget.in_use(), 0);
    }
}
