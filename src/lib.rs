//! Rust port of two allocators of EduEngine (MIT, Copyright (c) 2024 ArtemVetik): `VariableSizeMemoryAllocator` and
//! `RingBuffer`. They hand out offsets, never memory, so nothing here needs `unsafe`.
#![forbid(unsafe_code)]
use std::collections::{BTreeMap, VecDeque};

/// Hands out ranges of different sizes and joins neighbours when they are freed.
pub struct VariableSizeAllocator {
    /// offset -> (size, age)
    by_offset: BTreeMap<u64, (u64, u64)>,
    /// (size, age) -> offset. Among blocks of one size the C++ multimap finds the one added first, hence the age.
    by_size: BTreeMap<(u64, u64), u64>,
    free: u64,
    next_age: u64,
}

impl VariableSizeAllocator {
    pub fn new(size: u64) -> Self {
        let mut new = Self { by_offset: BTreeMap::new(), by_size: BTreeMap::new(), free: size, next_age: 0 };
        new.add(0, size);
        new
    }

    pub fn free_size(&self) -> u64 {
        self.free
    }

    /// The offset of a new range: the smallest free block that fits. None when there is none.
    pub fn allocate(&mut self, size: u64) -> Option<u64> {
        let (&(block, age), &offset) = self.by_size.range((size, 0)..).next()?;
        self.by_size.remove(&(block, age));
        self.by_offset.remove(&offset);
        if block > size {
            self.add(offset + size, block - size);
        }
        self.free -= size;
        Some(offset)
    }

    pub fn release(&mut self, offset: u64, size: u64) {
        let (mut start, mut length) = (offset, size);
        let before = self.by_offset.range(..=offset).next_back().map(|(&at, &(size, _))| (at, size));
        if let Some((at, before)) = before.filter(|(at, size)| at + size == offset) {
            self.take(at);
            start = at;
            length += before;
        }
        if let Some(&(after, _)) = self.by_offset.get(&(offset + size)) {
            self.take(offset + size);
            length += after;
        }
        self.add(start, length);
        self.free += size;
    }

    fn take(&mut self, offset: u64) {
        if let Some(key) = self.by_offset.remove(&offset) {
            self.by_size.remove(&key);
        }
    }

    fn add(&mut self, offset: u64, size: u64) {
        let key = (size, self.next_age);
        self.next_age += 1;
        let old = self.by_offset.insert(offset, key);
        assert!(old.is_none(), "offset {offset} is already free");
        self.by_size.insert(key, offset);
    }
}

/// What the direct and the compute queue have finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FenceValues {
    pub direct: u64,
    pub compute: u64,
}

impl FenceValues {
    /// Both queues are at least this far. (Not an ordering: two values can each be ahead on one queue.)
    pub fn reached_by(&self, done: &Self) -> bool {
        self.direct <= done.direct && self.compute <= done.compute
    }
}

struct FrameTail {
    fence: FenceValues,
    offset: u64,
    size: u64,
}

/// Ranges of a buffer that is written round and round; a frame's ranges come back when the GPU is done with it.
pub struct RingBuffer {
    frames: VecDeque<FrameTail>,
    head: u64,
    tail: u64,
    size: u64,
    used: u64,
    frame: u64,
}

impl RingBuffer {
    pub fn new(size: u64) -> Self {
        Self { frames: VecDeque::new(), head: 0, tail: 0, size, used: 0, frame: 0 }
    }

    pub fn used_size(&self) -> u64 {
        self.used
    }

    pub fn allocate(&mut self, size: u64) -> Option<u64> {
        if self.used == self.size {
            return None;
        }
        // The C++ adds without a check; a huge size wraps around there and is granted.
        let end = self.tail.checked_add(size)?;
        let (offset, taken) = if self.tail >= self.head {
            if end <= self.size {
                (self.tail, size)
            } else if size <= self.head {
                // From the start again; what is left at the end is lost until this frame is done.
                (0, self.size - self.tail + size)
            } else {
                return None;
            }
        } else if end <= self.head {
            (self.tail, size)
        } else {
            return None;
        };
        self.tail = offset + size;
        self.used += taken;
        self.frame += taken;
        Some(offset)
    }

    pub fn finish_frame(&mut self, fence: FenceValues) {
        if self.frame != 0 {
            self.frames.push_back(FrameTail { fence, offset: self.tail, size: self.frame });
            self.frame = 0;
        }
    }

    pub fn release_finished(&mut self, done: FenceValues) {
        while let Some(oldest) = self.frames.pop_front_if(|oldest| oldest.fence.reached_by(&done)) {
            self.used -= oldest.size;
            self.head = oldest.offset;
        }
    }
}
