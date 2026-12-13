//! Sv39 page tables (RISC-V privileged spec, section 10.4).
//!
//! Three levels of 512 eight-byte entries, 4 KiB pages. Only 4 KiB leaf
//! mappings are created; `translate` also understands superpage leaves.
//!
//! Policy enforced by `map`: a leaf must be readable or executable, never
//! writable and executable at once (W^X), and W requires R (W without R is a
//! reserved encoding). Leaves are created with A set, and D set when W is set,
//! so hardware without A/D updating does not fault on first access.

use crate::PAGE_SIZE;
use core::ops::Range;

pub const PTE_V: u64 = 1 << 0;
pub const PTE_R: u64 = 1 << 1;
pub const PTE_W: u64 = 1 << 2;
pub const PTE_X: u64 = 1 << 3;
pub const PTE_U: u64 = 1 << 4;
pub const PTE_G: u64 = 1 << 5;
pub const PTE_A: u64 = 1 << 6;
pub const PTE_D: u64 = 1 << 7;
/// Software bit (one of the two RSW bits): the leaf maps memory this table
/// does not own, such as device registers or a DMA buffer that belongs to a
/// kernel object. `teardown` unmaps such pages without reporting them.
pub const PTE_SHARED: u64 = 1 << 8;

const PERM_MASK: u64 = PTE_R | PTE_W | PTE_X | PTE_U | PTE_G;
const ENTRIES: usize = 512;
const SATP_MODE_SV39: u64 = 8 << 60;
const MAX_PA: usize = 1 << 56;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError {
    Misaligned,
    NonCanonical,
    PhysOutOfRange,
    InvalidFlags,
    AlreadyMapped,
    NotMapped,
    OutOfMemory,
}

/// Access to page-table memory. In the kernel this is the identity map; in
/// tests it is host memory.
pub trait TableMemory {
    /// Physical address of a newly allocated, zeroed 4 KiB table.
    fn alloc_table(&mut self) -> Option<usize>;
    /// Pointer through which the table at physical address `pa` can be accessed.
    fn table_ptr(&mut self, pa: usize) -> *mut [u64; ENTRIES];
}

pub fn is_canonical(va: usize) -> bool {
    let top = (va as i64) >> 38;
    top == 0 || top == -1
}

fn vpn(va: usize, level: usize) -> usize {
    (va >> (12 + 9 * level)) & (ENTRIES - 1)
}

fn pte_pa(pte: u64) -> usize {
    ((pte >> 10) as usize) << 12
}

fn is_leaf(pte: u64) -> bool {
    pte & (PTE_R | PTE_W | PTE_X) != 0
}

pub fn check_leaf_flags(flags: u64) -> Result<(), MapError> {
    let rwx = flags & (PTE_R | PTE_W | PTE_X);
    if flags & !(PERM_MASK | PTE_SHARED) != 0
        || rwx == 0
        || (flags & PTE_W != 0 && flags & PTE_R == 0)
        || (flags & PTE_W != 0 && flags & PTE_X != 0)
    {
        return Err(MapError::InvalidFlags);
    }
    Ok(())
}

pub struct PageTable {
    root: usize,
}

impl PageTable {
    pub fn new(mem: &mut impl TableMemory) -> Result<Self, MapError> {
        let root = mem.alloc_table().ok_or(MapError::OutOfMemory)?;
        Ok(PageTable { root })
    }

    pub fn root(&self) -> usize {
        self.root
    }

    /// A new table whose root entries in `shared` slots are copied from
    /// `parent`, so those subtrees (and later changes to them) are shared.
    pub fn new_sharing(
        mem: &mut impl TableMemory,
        parent: &PageTable,
        shared: Range<usize>,
    ) -> Result<Self, MapError> {
        let pt = Self::new(mem)?;
        for i in shared {
            let pte = unsafe { Self::entry(mem, parent.root, i).read_volatile() };
            // SAFETY: both tables are live 512-entry tables; i < 512.
            unsafe { Self::entry(mem, pt.root, i).write_volatile(pte) };
        }
        Ok(pt)
    }

    /// Frees everything reachable from root `slots`: calls `free(pa, false)`
    /// for each 4 KiB leaf page not marked `PTE_SHARED` and `free(pa, true)`
    /// for each intermediate table, then clears those root entries. The root table itself is not
    /// freed. Superpage leaves are reported as their base address and are a
    /// caller error in practice (this module never creates them).
    pub fn teardown(
        &mut self,
        mem: &mut impl TableMemory,
        slots: Range<usize>,
        mut free: impl FnMut(usize, bool),
    ) {
        for i in slots {
            let root_e = Self::entry(mem, self.root, i);
            // SAFETY: e points into a live page table.
            let pte = unsafe { root_e.read_volatile() };
            if pte & PTE_V != 0 {
                Self::teardown_table(mem, pte, 2, &mut free);
                unsafe { root_e.write_volatile(0) };
            }
        }
    }

    fn teardown_table(
        mem: &mut impl TableMemory,
        pte: u64,
        level: usize,
        free: &mut impl FnMut(usize, bool),
    ) {
        let pa = pte_pa(pte);
        if is_leaf(pte) || level == 0 {
            if pte & PTE_SHARED == 0 {
                free(pa, false);
            }
            return;
        }
        for j in 0..ENTRIES {
            // SAFETY: pa is a live intermediate table.
            let child = unsafe { Self::entry(mem, pa, j).read_volatile() };
            if child & PTE_V != 0 {
                Self::teardown_table(mem, child, level - 1, free);
            }
        }
        free(pa, true);
    }

    pub fn satp(&self, asid: u16) -> u64 {
        SATP_MODE_SV39 | (asid as u64) << 44 | (self.root >> 12) as u64
    }

    fn entry(mem: &mut impl TableMemory, table: usize, idx: usize) -> *mut u64 {
        // SAFETY: table_ptr yields a pointer to a 512-entry table; idx < 512.
        unsafe { (mem.table_ptr(table) as *mut u64).add(idx) }
    }

    /// Walks to the level-0 entry for `va`, allocating intermediate tables if
    /// `create` is set.
    fn walk(
        &self,
        mem: &mut impl TableMemory,
        va: usize,
        create: bool,
    ) -> Result<*mut u64, MapError> {
        let mut table = self.root;
        for level in [2, 1] {
            let e = Self::entry(mem, table, vpn(va, level));
            // SAFETY: e points into a live page table.
            let pte = unsafe { e.read_volatile() };
            if pte & PTE_V != 0 {
                if is_leaf(pte) {
                    return Err(MapError::AlreadyMapped);
                }
                table = pte_pa(pte);
            } else if create {
                let next = mem.alloc_table().ok_or(MapError::OutOfMemory)?;
                // SAFETY: as above.
                unsafe { e.write_volatile(((next >> 12) as u64) << 10 | PTE_V) };
                table = next;
            } else {
                return Err(MapError::NotMapped);
            }
        }
        Ok(Self::entry(mem, table, vpn(va, 0)))
    }

    pub fn map(
        &mut self,
        mem: &mut impl TableMemory,
        va: usize,
        pa: usize,
        flags: u64,
    ) -> Result<(), MapError> {
        if !va.is_multiple_of(PAGE_SIZE) || !pa.is_multiple_of(PAGE_SIZE) {
            return Err(MapError::Misaligned);
        }
        if !is_canonical(va) {
            return Err(MapError::NonCanonical);
        }
        if pa >= MAX_PA {
            return Err(MapError::PhysOutOfRange);
        }
        check_leaf_flags(flags)?;
        let e = self.walk(mem, va, true)?;
        // SAFETY: e points into a live page table.
        unsafe {
            if e.read_volatile() & PTE_V != 0 {
                return Err(MapError::AlreadyMapped);
            }
            let dirty = if flags & PTE_W != 0 { PTE_D } else { 0 };
            e.write_volatile(((pa >> 12) as u64) << 10 | flags | PTE_A | dirty | PTE_V);
        }
        Ok(())
    }

    /// Removes a 4 KiB mapping and returns the physical page it pointed to.
    /// Intermediate tables are not freed. The caller must flush the TLB.
    pub fn unmap(&mut self, mem: &mut impl TableMemory, va: usize) -> Result<usize, MapError> {
        if !va.is_multiple_of(PAGE_SIZE) {
            return Err(MapError::Misaligned);
        }
        if !is_canonical(va) {
            return Err(MapError::NonCanonical);
        }
        let e = self.walk(mem, va, false)?;
        // SAFETY: e points into a live page table.
        unsafe {
            let pte = e.read_volatile();
            if pte & PTE_V == 0 {
                return Err(MapError::NotMapped);
            }
            e.write_volatile(0);
            Ok(pte_pa(pte))
        }
    }

    /// Software walk: physical address and leaf PTE for `va`, if mapped.
    pub fn translate(&self, mem: &mut impl TableMemory, va: usize) -> Option<(usize, u64)> {
        if !is_canonical(va) {
            return None;
        }
        let mut table = self.root;
        for level in [2, 1, 0] {
            let e = Self::entry(mem, table, vpn(va, level));
            // SAFETY: e points into a live page table.
            let pte = unsafe { e.read_volatile() };
            if pte & PTE_V == 0 {
                return None;
            }
            if is_leaf(pte) {
                let page = 1usize << (12 + 9 * level);
                return Some((pte_pa(pte) + (va & (page - 1)), pte));
            }
            table = pte_pa(pte);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::boxed::Box;
    use std::vec::Vec;

    /// Tables live in boxed host arrays; their "physical" address is a fake
    /// address derived from the index.
    struct HostTables {
        tables: Vec<Box<[u64; ENTRIES]>>,
        limit: usize,
    }

    const FAKE_BASE: usize = 0x4000_0000;

    impl HostTables {
        fn new(limit: usize) -> Self {
            HostTables {
                tables: Vec::new(),
                limit,
            }
        }
    }

    impl TableMemory for HostTables {
        fn alloc_table(&mut self) -> Option<usize> {
            if self.tables.len() == self.limit {
                return None;
            }
            self.tables.push(Box::new([0; ENTRIES]));
            Some(FAKE_BASE + (self.tables.len() - 1) * PAGE_SIZE)
        }
        fn table_ptr(&mut self, pa: usize) -> *mut [u64; ENTRIES] {
            &mut *self.tables[(pa - FAKE_BASE) / PAGE_SIZE]
        }
    }

    const RW: u64 = PTE_R | PTE_W;

    #[test]
    fn map_translate_unmap() {
        let mut m = HostTables::new(16);
        let mut pt = PageTable::new(&mut m).unwrap();
        pt.map(&mut m, 0x8020_0000, 0x8020_0000, PTE_R | PTE_X | PTE_G)
            .unwrap();
        let (pa, pte) = pt.translate(&mut m, 0x8020_0123).unwrap();
        assert_eq!(pa, 0x8020_0123);
        assert_eq!(
            pte & (PTE_R | PTE_W | PTE_X | PTE_G | PTE_A | PTE_D | PTE_V),
            PTE_R | PTE_X | PTE_G | PTE_A | PTE_V
        );
        assert_eq!(pt.translate(&mut m, 0x8020_1000), None);
        assert_eq!(pt.unmap(&mut m, 0x8020_0000), Ok(0x8020_0000));
        assert_eq!(pt.translate(&mut m, 0x8020_0000), None);
        assert_eq!(pt.unmap(&mut m, 0x8020_0000), Err(MapError::NotMapped));
        assert_eq!(pt.unmap(&mut m, 0x1_0000_0000), Err(MapError::NotMapped));
    }

    #[test]
    fn writable_leaf_is_dirty() {
        let mut m = HostTables::new(16);
        let mut pt = PageTable::new(&mut m).unwrap();
        pt.map(&mut m, 0x1000, 0x9000, RW).unwrap();
        let (_, pte) = pt.translate(&mut m, 0x1000).unwrap();
        assert_eq!(pte & (PTE_A | PTE_D), PTE_A | PTE_D);
    }

    #[test]
    fn flag_policy() {
        let mut m = HostTables::new(16);
        let mut pt = PageTable::new(&mut m).unwrap();
        for bad in [
            0,
            PTE_W,
            PTE_W | PTE_X,
            PTE_R | PTE_W | PTE_X,
            PTE_R | PTE_V,
            PTE_R | PTE_A,
            PTE_U,
            PTE_G,
        ] {
            assert_eq!(
                pt.map(&mut m, 0x1000, 0x1000, bad),
                Err(MapError::InvalidFlags),
                "{bad:#x}"
            );
        }
        for good in [
            PTE_R,
            RW,
            PTE_X,
            PTE_R | PTE_X,
            RW | PTE_U,
            PTE_R | PTE_X | PTE_U | PTE_G,
        ] {
            check_leaf_flags(good).unwrap();
        }
    }

    #[test]
    fn address_checks() {
        let mut m = HostTables::new(16);
        let mut pt = PageTable::new(&mut m).unwrap();
        assert_eq!(
            pt.map(&mut m, 0x1001, 0x1000, PTE_R),
            Err(MapError::Misaligned)
        );
        assert_eq!(
            pt.map(&mut m, 0x1000, 0x1001, PTE_R),
            Err(MapError::Misaligned)
        );
        // Bit 38 clear but bit 39 set: non-canonical.
        assert_eq!(
            pt.map(&mut m, 1 << 39, 0x1000, PTE_R),
            Err(MapError::NonCanonical)
        );
        assert_eq!(
            pt.map(&mut m, 0x1000, 1 << 56, PTE_R),
            Err(MapError::PhysOutOfRange)
        );
        // Highest and lowest canonical pages both work.
        pt.map(&mut m, (1 << 38) - PAGE_SIZE, 0x2000, PTE_R)
            .unwrap();
        pt.map(&mut m, 0xffff_ffc0_0000_0000, 0x3000, PTE_R)
            .unwrap();
        assert_eq!(
            pt.translate(&mut m, 0xffff_ffc0_0000_0010).map(|t| t.0),
            Some(0x3010)
        );
        assert_eq!(pt.translate(&mut m, 1 << 39), None);
    }

    #[test]
    fn double_map_rejected() {
        let mut m = HostTables::new(16);
        let mut pt = PageTable::new(&mut m).unwrap();
        pt.map(&mut m, 0x5000, 0x5000, PTE_R).unwrap();
        assert_eq!(
            pt.map(&mut m, 0x5000, 0x6000, RW),
            Err(MapError::AlreadyMapped)
        );
        assert_eq!(pt.translate(&mut m, 0x5000).map(|t| t.0), Some(0x5000));
    }

    #[test]
    fn out_of_table_memory() {
        // Root plus one more table: the level-1 table fits, level 0 does not.
        let mut m = HostTables::new(2);
        let mut pt = PageTable::new(&mut m).unwrap();
        assert_eq!(
            pt.map(&mut m, 0x1000, 0x1000, PTE_R),
            Err(MapError::OutOfMemory)
        );
        assert_eq!(pt.translate(&mut m, 0x1000), None);
    }

    #[test]
    fn dense_range_across_table_boundaries() {
        let mut m = HostTables::new(64);
        let mut pt = PageTable::new(&mut m).unwrap();
        // 3 * 512 + 7 pages starting just below a 2 MiB boundary.
        let start = 0x8000_0000 + 0x20_0000 - 3 * PAGE_SIZE;
        let n = 3 * 512 + 7;
        for i in 0..n {
            pt.map(
                &mut m,
                start + i * PAGE_SIZE,
                0x1_0000_0000 + i * PAGE_SIZE,
                RW,
            )
            .unwrap();
        }
        for i in 0..n {
            assert_eq!(
                pt.translate(&mut m, start + i * PAGE_SIZE).map(|t| t.0),
                Some(0x1_0000_0000 + i * PAGE_SIZE)
            );
        }
        assert_eq!(pt.translate(&mut m, start - PAGE_SIZE), None);
        assert_eq!(pt.translate(&mut m, start + n * PAGE_SIZE), None);
        // 1 root + 1 L1 + 5 L0 tables (the range touches 5 distinct 2 MiB regions).
        assert_eq!(m.tables.len(), 7);
    }

    #[test]
    fn sharing_and_teardown() {
        let mut m = HostTables::new(64);
        let mut kernel = PageTable::new(&mut m).unwrap();
        kernel
            .map(&mut m, 0x8020_0000, 0x8020_0000, PTE_R | PTE_X)
            .unwrap();
        let mut user = PageTable::new_sharing(&mut m, &kernel, 0..128).unwrap();
        // Shared kernel mapping visible; later kernel changes visible too.
        assert!(user.translate(&mut m, 0x8020_0000).is_some());
        kernel.map(&mut m, 0x8020_1000, 0x8020_1000, PTE_R).unwrap();
        assert!(user.translate(&mut m, 0x8020_1000).is_some());
        // User mappings are private.
        let ua = 0x20_0000_0000;
        for i in 0..3 {
            user.map(
                &mut m,
                ua + i * PAGE_SIZE,
                0x9000_0000 + i * PAGE_SIZE,
                RW | PTE_U,
            )
            .unwrap();
        }
        user.map(&mut m, ua + 0x4000_0000, 0x9100_0000, PTE_R | PTE_U)
            .unwrap();
        // A shared page (device or DMA memory) is unmapped but not reported.
        user.map(
            &mut m,
            ua + 0x4000_1000,
            0x1000_1000,
            RW | PTE_U | PTE_SHARED,
        )
        .unwrap();
        assert_eq!(kernel.translate(&mut m, ua), None);
        let mut leaves = Vec::new();
        let mut tables = 0;
        user.teardown(&mut m, 128..256, |pa, is_table| {
            if is_table {
                tables += 1
            } else {
                leaves.push(pa)
            }
        });
        leaves.sort();
        assert_eq!(leaves, [0x9000_0000, 0x9000_1000, 0x9000_2000, 0x9100_0000]);
        // The two VAs are 1 GiB apart, so two root slots: 2 L1 + 2 L0 tables.
        assert_eq!(tables, 4);
        assert_eq!(user.translate(&mut m, ua), None);
        // Kernel side untouched.
        assert!(user.translate(&mut m, 0x8020_0000).is_some());
        assert!(kernel.translate(&mut m, 0x8020_1000).is_some());
    }

    #[test]
    fn satp_encoding() {
        let mut m = HostTables::new(1);
        let pt = PageTable::new(&mut m).unwrap();
        let satp = pt.satp(3);
        assert_eq!(satp >> 60, 8);
        assert_eq!((satp >> 44) & 0xffff, 3);
        assert_eq!(((satp & ((1 << 44) - 1)) << 12) as usize, FAKE_BASE);
    }
}
