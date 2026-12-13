//! Kernel logic that does not touch hardware directly, so it can be unit-tested
//! on the development host (`tools/host-test.sh`). Everything here is `no_std`
//! and allocation-free; callers supply memory.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod abi;
pub mod cap;
pub mod elf;
pub mod fdt;
pub mod frame;
pub mod heap;
pub mod sv39;

pub const PAGE_SIZE: usize = 4096;

/// A physical address range `[base, base + size)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub base: u64,
    pub size: u64,
}

impl Region {
    pub fn end(&self) -> u64 {
        self.base.saturating_add(self.size)
    }

    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.base && addr < self.end()
    }

    pub fn overlaps(&self, other: &Region) -> bool {
        self.base < other.end() && other.base < self.end()
    }
}

pub const fn align_down(x: usize, a: usize) -> usize {
    x & !(a - 1)
}

pub const fn align_up(x: usize, a: usize) -> usize {
    (x + a - 1) & !(a - 1)
}
