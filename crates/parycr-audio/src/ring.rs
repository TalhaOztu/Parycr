//! Wait-free single-producer single-consumer (SPSC) ring buffer.

use std::cell::UnsafeCell;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Cache-line padded atomic index preventing false sharing between producer and consumer cores.
#[repr(align(64))]
struct PaddedAtomicUsize(AtomicUsize);

struct RingState<T> {
    buffer: Box<[UnsafeCell<T>]>,
    mask: usize,
    read_idx: PaddedAtomicUsize,
    write_idx: PaddedAtomicUsize,
}

// Disjoint slot ownership is guaranteed by the SPSC protocol: only `Producer` mutates
// `write_idx` and writes slots in `[write_idx, read_idx + capacity)`, while only `Consumer`
// mutates `read_idx` and reads slots in `[read_idx, write_idx)`, synchronized via Acquire/Release.
unsafe impl<T: Send + Copy + Default> Sync for RingState<T> {}
unsafe impl<T: Send + Copy + Default> Send for RingState<T> {}

/// Producer handle for a wait-free SPSC ring buffer.
pub struct Producer<T: Copy + Default> {
    state: Arc<RingState<T>>,
}

/// Consumer handle for a wait-free SPSC ring buffer.
pub struct Consumer<T: Copy + Default> {
    state: Arc<RingState<T>>,
}

unsafe impl<T: Send + Copy + Default> Send for Producer<T> {}
unsafe impl<T: Send + Copy + Default> Send for Consumer<T> {}

/// Creates a wait-free SPSC ring buffer holding at least `capacity` elements.
///
/// The actual allocated capacity is rounded up to the next power of two so index wrapping
/// uses a single bitmask operation with zero locks and zero heap allocations on push/pop.
///
/// # Panics
/// Panics if `capacity == 0` or rounding up overflows `usize`.
pub fn spsc_ring<T: Copy + Default>(capacity: usize) -> (Producer<T>, Consumer<T>) {
    assert!(capacity > 0, "SPSC ring buffer capacity must be non-zero");
    let cap = capacity
        .checked_next_power_of_two()
        .expect("SPSC ring buffer capacity overflow");
    let mut vec = Vec::with_capacity(cap);
    for _ in 0..cap {
        vec.push(UnsafeCell::new(T::default()));
    }
    let state = Arc::new(RingState {
        buffer: vec.into_boxed_slice(),
        mask: cap - 1,
        read_idx: PaddedAtomicUsize(AtomicUsize::new(0)),
        write_idx: PaddedAtomicUsize(AtomicUsize::new(0)),
    });
    (
        Producer {
            state: Arc::clone(&state),
        },
        Consumer { state },
    )
}

impl<T: Copy + Default> Producer<T> {
    /// Returns the total slot capacity of the ring buffer.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.state.buffer.len()
    }

    /// Returns the number of elements currently queued in the ring buffer.
    #[inline]
    pub fn len(&self) -> usize {
        let write = self.state.write_idx.0.load(Ordering::Relaxed);
        let read = self.state.read_idx.0.load(Ordering::Acquire);
        write.wrapping_sub(read)
    }

    /// Returns `true` if the ring buffer currently holds zero elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the number of additional elements that can be pushed without blocking or dropping.
    #[inline]
    pub fn free_space(&self) -> usize {
        self.capacity().saturating_sub(self.len())
    }

    /// Pushes as many items from `data` as fit without waiting, returning the count written.
    pub fn push_slice(&mut self, data: &[T]) -> usize {
        if data.is_empty() {
            return 0;
        }
        let cap = self.state.buffer.len();
        let write = self.state.write_idx.0.load(Ordering::Relaxed);
        let read = self.state.read_idx.0.load(Ordering::Acquire);
        let used = write.wrapping_sub(read);
        let avail = cap.saturating_sub(used);
        let count = data.len().min(avail);
        if count == 0 {
            return 0;
        }

        let start = write & self.state.mask;
        let first = count.min(cap - start);
        let second = count - first;
        let base = self.state.buffer.as_ptr() as *mut T;

        unsafe {
            ptr::copy_nonoverlapping(data.as_ptr(), base.add(start), first);
            if second > 0 {
                ptr::copy_nonoverlapping(data.as_ptr().add(first), base, second);
            }
        }

        self.state
            .write_idx
            .0
            .store(write.wrapping_add(count), Ordering::Release);
        count
    }

    /// Pushes a single element if space is available, returning `false` when full.
    #[inline]
    pub fn push(&mut self, item: T) -> bool {
        self.push_slice(std::slice::from_ref(&item)) == 1
    }
}

impl<T: Copy + Default> Consumer<T> {
    /// Returns the total slot capacity of the ring buffer.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.state.buffer.len()
    }

    /// Returns the number of elements currently available to pop.
    #[inline]
    pub fn len(&self) -> usize {
        let write = self.state.write_idx.0.load(Ordering::Acquire);
        let read = self.state.read_idx.0.load(Ordering::Relaxed);
        write.wrapping_sub(read)
    }

    /// Returns `true` if no elements are currently available.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the number of free slots remaining in the ring buffer.
    #[inline]
    pub fn free_space(&self) -> usize {
        self.capacity().saturating_sub(self.len())
    }

    /// Pops up to `out.len()` elements without waiting, returning the count read.
    pub fn pop_slice(&mut self, out: &mut [T]) -> usize {
        if out.is_empty() {
            return 0;
        }
        let cap = self.state.buffer.len();
        let read = self.state.read_idx.0.load(Ordering::Relaxed);
        let write = self.state.write_idx.0.load(Ordering::Acquire);
        let avail = write.wrapping_sub(read);
        let count = out.len().min(avail);
        if count == 0 {
            return 0;
        }

        let start = read & self.state.mask;
        let first = count.min(cap - start);
        let second = count - first;
        let base = self.state.buffer.as_ptr() as *const T;

        unsafe {
            ptr::copy_nonoverlapping(base.add(start), out.as_mut_ptr(), first);
            if second > 0 {
                ptr::copy_nonoverlapping(base, out.as_mut_ptr().add(first), second);
            }
        }

        self.state
            .read_idx
            .0
            .store(read.wrapping_add(count), Ordering::Release);
        count
    }

    /// Pops a single element if available.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        let mut item = T::default();
        if self.pop_slice(std::slice::from_mut(&mut item)) == 1 {
            Some(item)
        } else {
            None
        }
    }

    /// Discards up to `max_items` queued elements without copying them.
    pub fn discard(&mut self, max_items: usize) -> usize {
        let read = self.state.read_idx.0.load(Ordering::Relaxed);
        let write = self.state.write_idx.0.load(Ordering::Acquire);
        let avail = write.wrapping_sub(read);
        let drop_count = max_items.min(avail);
        if drop_count > 0 {
            self.state
                .read_idx
                .0
                .store(read.wrapping_add(drop_count), Ordering::Release);
        }
        drop_count
    }
}
