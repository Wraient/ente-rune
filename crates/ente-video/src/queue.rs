//! Bounded entry- and byte-capped queues with blocking backpressure.

use crate::types::{AudioChunk, VideoFrame, lock_unpoison};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

pub trait QueuedItem {
    fn byte_len(&self) -> usize;
}
impl QueuedItem for VideoFrame {
    fn byte_len(&self) -> usize {
        self.planes[0].len() + self.planes[1].len()
    }
}
impl QueuedItem for AudioChunk {
    fn byte_len(&self) -> usize {
        self.samples.len() * std::mem::size_of::<i16>()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PushInterrupted<T> {
    Stopped,
    Paused(T),
    Oversized,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lifecycle {
    Open,
    Finished,
    Closed,
}

#[derive(Debug)]
struct Inner<T> {
    items: VecDeque<T>,
    bytes: usize,
    max_items: usize,
    max_bytes: usize,
    waiters: usize,
    life: Lifecycle,
}

#[derive(Debug)]
pub(crate) struct BoundedQueue<T> {
    inner: Mutex<Inner<T>>,
    not_full: Condvar,
    not_empty: Condvar,
}

impl<T: QueuedItem> BoundedQueue<T> {
    pub(crate) fn new(max_items: usize, max_bytes: usize) -> Arc<Self> {
        let (max_items, max_bytes) = (max_items.max(1), max_bytes.max(1));
        Arc::new(Self {
            inner: Mutex::new(Inner {
                items: VecDeque::with_capacity(max_items),
                bytes: 0,
                max_items,
                max_bytes,
                waiters: 0,
                life: Lifecycle::Open,
            }),
            not_full: Condvar::new(),
            not_empty: Condvar::new(),
        })
    }
    pub(crate) fn push(&self, item: T, stop: &AtomicBool, pause: &AtomicBool) -> Result<(), PushInterrupted<T>> {
        let len = item.byte_len();
        let mut g = lock_unpoison(&self.inner);
        loop {
            if stop.load(Ordering::Acquire) || g.life == Lifecycle::Finished {
                return Err(PushInterrupted::Stopped);
            }
            if g.life == Lifecycle::Closed {
                return Ok(());
            }
            if len > g.max_bytes {
                return Err(PushInterrupted::Oversized);
            }
            if pause.load(Ordering::Acquire) {
                return Err(PushInterrupted::Paused(item));
            }
            if g.items.len() < g.max_items && g.bytes.saturating_add(len) <= g.max_bytes {
                g.bytes = g.bytes.saturating_add(len);
                g.items.push_back(item);
                self.not_empty.notify_all();
                return Ok(());
            }
            g.waiters += 1;
            g = self.not_full.wait(g).unwrap_or_else(PoisonError::into_inner);
            g.waiters -= 1;
        }
    }
    pub(crate) fn wake_producers(&self) {
        let _g = lock_unpoison(&self.inner);
        self.not_full.notify_all();
    }
    pub(crate) fn finish(&self, close: bool) {
        let mut g = lock_unpoison(&self.inner);
        g.life = match (g.life, close) {
            (_, true) | (Lifecycle::Closed, false) => Lifecycle::Closed,
            (Lifecycle::Open | Lifecycle::Finished, false) => Lifecycle::Finished,
        };
        self.not_full.notify_all();
        self.not_empty.notify_all();
    }
    #[cfg(test)]
    pub(crate) fn waiters(&self) -> usize {
        lock_unpoison(&self.inner).waiters
    }
}

/// Consumer handle for decoded frames or audio chunks.
#[derive(Debug)]
pub struct QueueReader<T: QueuedItem>(pub(crate) Arc<BoundedQueue<T>>);

impl<T: QueuedItem> Drop for QueueReader<T> {
    fn drop(&mut self) {
        self.0.finish(true);
    }
}

impl<T: QueuedItem> QueueReader<T> {
    fn pop_inner(&self, block: bool) -> Option<T> {
        let mut g = lock_unpoison(&self.0.inner);
        loop {
            if let Some(item) = g.items.pop_front() {
                g.bytes = g.bytes.saturating_sub(item.byte_len());
                self.0.not_full.notify_one();
                return Some(item);
            }
            if !block || g.life != Lifecycle::Open {
                return None;
            }
            g = self.0.not_empty.wait(g).unwrap_or_else(PoisonError::into_inner);
        }
    }
    pub fn try_pop(&self) -> Option<T> {
        self.pop_inner(false)
    }
    pub fn pop(&self) -> Option<T> {
        self.pop_inner(true)
    }
    pub fn len(&self) -> usize {
        lock_unpoison(&self.0.inner).items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn wait_until_full(&self, t: Duration) -> bool {
        let q = &self.0;
        let (g, _) = q
            .not_empty
            .wait_timeout_while(lock_unpoison(&q.inner), t, |g| {
                g.items.len() < g.max_items && g.life == Lifecycle::Open
            })
            .unwrap_or_else(PoisonError::into_inner);
        g.items.len() >= g.max_items
    }
}

#[cfg(test)]
#[path = "queue_tests.rs"]
mod tests;
