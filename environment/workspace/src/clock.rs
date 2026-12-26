// SPDX-License-Identifier: MIT
//! Deterministic thread-local virtual clock and lock-hold-tracking mutex.

use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::metrics::EngineMetrics;

pub const TICKS_MEM_OP: u64 = 1;
pub const TICKS_IO_PAGE: u64 = 4;
pub const TICKS_FSYNC: u64 = 50;
pub const TICKS_SST_ENTRY: u64 = 1;

thread_local! {
    static THREAD_TICKS: Cell<u64> = const { Cell::new(0) };
    static THREAD_SST_PROBES: Cell<u64> = const { Cell::new(0) };
}

#[derive(Debug, Default)]
pub struct VirtualClock {
    global_ticks: AtomicU64,
}

impl VirtualClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn advance(&self, ticks: u64) {
        if ticks > 0 {
            self.global_ticks.fetch_add(ticks, Ordering::Relaxed);
            THREAD_TICKS.with(|c| c.set(c.get().saturating_add(ticks)));
        }
    }

    pub fn global_now(&self) -> u64 {
        self.global_ticks.load(Ordering::Relaxed)
    }

    pub fn thread_now(&self) -> u64 {
        THREAD_TICKS.with(Cell::get)
    }
}

pub fn thread_sst_probes_now() -> u64 {
    THREAD_SST_PROBES.with(Cell::get)
}

pub fn bump_thread_sst_probes() {
    THREAD_SST_PROBES.with(|c| c.set(c.get().saturating_add(1)));
}

pub struct TrackedMutex<T> {
    inner: Mutex<T>,
    metrics: Arc<EngineMetrics>,
}

impl<T> TrackedMutex<T> {
    pub fn new(value: T, metrics: Arc<EngineMetrics>) -> Self {
        Self {
            inner: Mutex::new(value),
            metrics,
        }
    }

    pub fn lock(&self) -> TrackedMutexGuard<'_, T> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let start_tick = self.metrics.clock.thread_now();
        self.metrics.clock.advance(1);
        TrackedMutexGuard {
            guard,
            metrics: &self.metrics,
            start_tick,
        }
    }
}

pub struct TrackedMutexGuard<'a, T> {
    guard: MutexGuard<'a, T>,
    metrics: &'a EngineMetrics,
    start_tick: u64,
}

impl<T> Deref for TrackedMutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl<T> DerefMut for TrackedMutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

impl<T> Drop for TrackedMutexGuard<'_, T> {
    fn drop(&mut self) {
        let held = self
            .metrics
            .clock
            .thread_now()
            .saturating_sub(self.start_tick)
            .max(1);
        self.metrics.record_lock_hold(held);
    }
}
