//! Mounting (with log recovery), formatting, transactions, and the
//! operations the fs service offers.
//!
//! Every change is a transaction. Blocks it modifies are collected in an
//! in-memory write set and reach the disk only at commit: first into the
//! log, then a header naming them (the commit point), then their home
//! locations, then the header is cleared. Each stage is flushed before the
//! next. An operation that fails part-way discards its write set, so it
//! changes nothing on disk. A crash at any point leaves either the old
//! state or, after the log is replayed at mount, the new one.

use crate::crc32c;
use crate::layout::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotFound,
    Exists,
    NotDir,
    IsDir,
    NotEmpty,
    NameTooLong,
    Invalid,
    /// ".." would leave the directory the path is resolved in.
    Escapes,
    NoSpace,
    TooBig,
    ReadOnly,
    /// The inode behind a handle was deleted (and maybe reused).
    Stale,
    /// A block failed its checksum (or names something impossible).
    Corrupt(u32),
    /// The device failed. No further changes are made until the next mount.
    Device,
    /// Block 0 is all zeros.
    NotFormatted,
    /// Block 0 is not a valid version-1 superblock, or the device is
    /// smaller than it says.
    BadSuperblock,
    /// The operation would change more blocks than a transaction holds.
    TooManyBlocks,
}

pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceError;

impl From<DeviceError> for Error {
    fn from(_: DeviceError) -> Error {
        Error::Device
    }
}

/// A disk of 4 KiB blocks.
pub trait BlockDevice {
    fn blocks(&self) -> u32;
    fn read(&mut self, block: u32, buf: &mut [u8; BLOCK]) -> core::result::Result<(), DeviceError>;
    fn write(&mut self, block: u32, buf: &[u8; BLOCK]) -> core::result::Result<(), DeviceError>;
    /// Returns once every completed write is durable.
    fn flush(&mut self) -> core::result::Result<(), DeviceError>;
    fn read_only(&self) -> bool {
        false
    }
}

/// Memory for the write set, kept out of `Fs` so it can live in a static.
pub struct Mem {
    tx: [[u8; BLOCK]; TX_MAX],
}

impl Mem {
    pub const fn new() -> Mem {
        Mem {
            tx: [[0; BLOCK]; TX_MAX],
        }
    }
}

impl Default for Mem {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MountInfo {
    /// Blocks of a committed transaction replayed from the log.
    pub recovered: usize,
    /// The log held a transaction whose blocks failed their checksums; it
    /// was dropped (it had not reached its home locations).
    pub discarded: bool,
    /// The log header failed its checksum (a write cut short) and was reset.
    pub header_damaged: bool,
    /// Read-only device: the replay is held in memory, not written.
    pub in_memory: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub ino: u32,
    pub gen: u32,
    pub kind: u8,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatFs {
    pub blocks: u32,
    pub free_blocks: u32,
    pub inodes: u32,
    pub free_inodes: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OpenFlags {
    pub create: bool,
    pub excl: bool,
    pub trunc: bool,
    pub directory: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Verify {
    None,
    Trailer,
    Crc(u32),
}

fn verify(b: &[u8; BLOCK], blk: u32, v: Verify) -> Result<()> {
    let ok = match v {
        Verify::None => true,
        Verify::Trailer => trailer_ok(b),
        Verify::Crc(c) => crc32c(b) == c,
    };
    if ok {
        Ok(())
    } else {
        Err(Error::Corrupt(blk))
    }
}

const MAX_DEPTH: usize = 64;

/// Directories from the base to the current point of a path walk.
pub(crate) struct Walk {
    stack: [u32; MAX_DEPTH],
    depth: usize,
}

impl Walk {
    fn new() -> Walk {
        Walk {
            stack: [0; MAX_DEPTH],
            depth: 0,
        }
    }

    fn top(&self) -> u32 {
        self.stack[self.depth - 1]
    }

    fn contains(&self, ino: u32) -> bool {
        self.stack[..self.depth].contains(&ino)
    }
}

pub struct Fs<'m, D: BlockDevice> {
    dev: D,
    mem: &'m mut Mem,
    pub(crate) lay: Layout,
    read_only: bool,
    failed: bool,
    seq: u64,
    in_tx: bool,
    tx_len: usize,
    tx_home: [u32; TX_MAX],
    hint: u32,
}

impl<'m, D: BlockDevice> Fs<'m, D> {
    pub fn layout(&self) -> Layout {
        self.lay
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Refuses all further changes (used after a check finds damage).
    pub fn set_read_only(&mut self) {
        self.read_only = true;
    }

    pub fn device(&mut self) -> &mut D {
        &mut self.dev
    }

    pub fn into_device(self) -> D {
        self.dev
    }

    /// Writes an empty filesystem over the whole device (up to MAX_BLOCKS),
    /// then mounts it.
    pub fn format(mut dev: D, mem: &'m mut Mem) -> Result<Self> {
        if dev.read_only() {
            return Err(Error::ReadOnly);
        }
        let lay = Layout::new(dev.blocks().min(MAX_BLOCKS)).ok_or(Error::NoSpace)?;
        let b = &mut mem.tx[0];
        Superblock { layout: lay }.encode(b);
        dev.write(0, b)?;
        LogHeader {
            seq: 0,
            count: 0,
            entries: [Ptr::NONE; TX_MAX],
        }
        .encode(b);
        dev.write(lay.log_start, b)?;
        for blk in 0..lay.inode_blocks {
            b.fill(0);
            for k in 0..INODES_PER_BLOCK {
                let ino = blk * INODES_PER_BLOCK as u32 + k as u32;
                let inode = if ino == ROOT_INO {
                    Inode {
                        kind: KIND_DIR,
                        nlink: 1,
                        ..Inode::free(ROOT_GEN)
                    }
                } else {
                    Inode::free(0)
                };
                inode.encode(&mut b[k * INODE_SIZE..]);
            }
            dev.write(lay.inode_start + blk, b)?;
        }
        b.fill(0);
        for blk in 0..lay.data_start {
            b[blk as usize / 8] |= 1 << (blk % 8);
        }
        set_trailer(b);
        dev.write(lay.bitmap, b)?;
        dev.flush()?;
        Ok(Self::mount(dev, mem)?.0)
    }

    /// Reads the superblock and replays a committed transaction left in
    /// the log, if any.
    pub fn mount(mut dev: D, mem: &'m mut Mem) -> Result<(Self, MountInfo)> {
        let b = &mut mem.tx[0];
        dev.read(0, b)?;
        if b.iter().all(|&x| x == 0) {
            return Err(Error::NotFormatted);
        }
        let sb = Superblock::decode(b).ok_or(Error::BadSuperblock)?;
        if sb.layout.blocks > dev.blocks() {
            return Err(Error::BadSuperblock);
        }
        let read_only = dev.read_only();
        let mut fs = Fs {
            dev,
            mem,
            lay: sb.layout,
            read_only,
            failed: false,
            seq: 0,
            in_tx: false,
            tx_len: 0,
            tx_home: [0; TX_MAX],
            hint: sb.layout.data_start,
        };
        let info = fs.recover()?;
        Ok((fs, info))
    }

    fn recover(&mut self) -> Result<MountInfo> {
        let mut info = MountInfo::default();
        let ls = self.lay.log_start;
        let mut h = [0u8; BLOCK];
        self.dev.read(ls, &mut h)?;
        let Some(hdr) = LogHeader::decode(&h) else {
            info.header_damaged = true;
            if !self.read_only {
                self.write_header(&[])?;
                self.dev.flush()?;
            }
            return Ok(info);
        };
        self.seq = hdr.seq;
        if hdr.count == 0 {
            return Ok(info);
        }
        let entries = &hdr.entries[..hdr.count];
        // Check the whole transaction before applying any of it.
        let mut complete = true;
        for (i, e) in entries.iter().enumerate() {
            self.dev.read(ls + 1 + i as u32, &mut h)?;
            let home_ok = e.block >= self.lay.inode_start && e.block < self.lay.blocks;
            if !home_ok || crc32c(&h) != e.crc {
                complete = false;
                break;
            }
        }
        if !complete {
            info.discarded = true;
        } else if self.read_only {
            for (i, e) in entries.iter().enumerate() {
                let slot = match self.tx_index(e.block) {
                    Some(s) => s,
                    None => {
                        self.tx_home[self.tx_len] = e.block;
                        self.tx_len += 1;
                        self.tx_len - 1
                    }
                };
                self.dev.read(ls + 1 + i as u32, &mut self.mem.tx[slot])?;
            }
            info.recovered = hdr.count;
            info.in_memory = true;
            return Ok(info);
        } else {
            for (i, e) in entries.iter().enumerate() {
                self.dev.read(ls + 1 + i as u32, &mut h)?;
                self.dev.write(e.block, &h)?;
            }
            self.dev.flush()?;
            info.recovered = hdr.count;
        }
        if !self.read_only {
            self.seq += 1;
            self.write_header(&[])?;
            self.dev.flush()?;
        }
        Ok(info)
    }

    fn write_header(&mut self, entries: &[Ptr]) -> Result<()> {
        let mut e = [Ptr::NONE; TX_MAX];
        e[..entries.len()].copy_from_slice(entries);
        let mut h = [0u8; BLOCK];
        LogHeader {
            seq: self.seq,
            count: entries.len(),
            entries: e,
        }
        .encode(&mut h);
        self.dev.write(self.lay.log_start, &h)?;
        Ok(())
    }

    // Transactions.

    fn begin(&mut self) -> Result<()> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        if self.failed {
            return Err(Error::Device);
        }
        debug_assert!(!self.in_tx && self.tx_len == 0);
        self.in_tx = true;
        Ok(())
    }

    fn abort(&mut self) {
        self.in_tx = false;
        self.tx_len = 0;
    }

    fn commit(&mut self) -> Result<()> {
        self.in_tx = false;
        let n = self.tx_len;
        if n == 0 {
            return Ok(());
        }
        let r = self.write_transaction(n);
        self.tx_len = 0;
        if r.is_err() {
            self.failed = true;
        }
        r
    }

    fn write_transaction(&mut self, n: usize) -> Result<()> {
        let ls = self.lay.log_start;
        let mut entries = [Ptr::NONE; TX_MAX];
        for (i, e) in entries[..n].iter_mut().enumerate() {
            let home = self.tx_home[i];
            if home == self.lay.bitmap {
                set_trailer(&mut self.mem.tx[i]);
            }
            *e = Ptr {
                block: home,
                crc: crc32c(&self.mem.tx[i]),
            };
            self.dev.write(ls + 1 + i as u32, &self.mem.tx[i])?;
        }
        self.dev.flush()?;
        self.seq += 1;
        self.write_header(&entries[..n])?;
        self.dev.flush()?;
        for i in 0..n {
            self.dev.write(self.tx_home[i], &self.mem.tx[i])?;
        }
        self.dev.flush()?;
        self.write_header(&[])
    }

    fn txn<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.begin()?;
        match f(self) {
            Ok(v) => {
                self.commit()?;
                Ok(v)
            }
            Err(e) => {
                self.abort();
                Err(e)
            }
        }
    }

    fn tx_index(&self, b: u32) -> Option<usize> {
        self.tx_home[..self.tx_len].iter().position(|&h| h == b)
    }

    fn tx_slot(&mut self, b: u32) -> Result<(usize, bool)> {
        debug_assert!(self.in_tx, "change outside a transaction");
        if let Some(i) = self.tx_index(b) {
            return Ok((i, false));
        }
        if self.tx_len == TX_MAX {
            return Err(Error::TooManyBlocks);
        }
        self.tx_home[self.tx_len] = b;
        self.tx_len += 1;
        Ok((self.tx_len - 1, true))
    }

    /// The write-set copy of block `b`, read and verified first if it is
    /// not in the set yet.
    fn tx_load(&mut self, b: u32, v: Verify) -> Result<&mut [u8; BLOCK]> {
        let (i, new) = self.tx_slot(b)?;
        if new {
            let r = self
                .dev
                .read(b, &mut self.mem.tx[i])
                .map_err(Error::from)
                .and_then(|()| verify(&self.mem.tx[i], b, v));
            if let Err(e) = r {
                self.tx_len -= 1;
                return Err(e);
            }
        }
        Ok(&mut self.mem.tx[i])
    }

    /// The write-set copy of `b`, zeroed: for a block whose old contents do
    /// not matter.
    fn tx_zero(&mut self, b: u32) -> Result<&mut [u8; BLOCK]> {
        let (i, _) = self.tx_slot(b)?;
        self.mem.tx[i].fill(0);
        Ok(&mut self.mem.tx[i])
    }

    /// Drops a freed block from the write set: its contents no longer
    /// matter.
    fn tx_forget(&mut self, b: u32) {
        if let Some(i) = self.tx_index(b) {
            let last = self.tx_len - 1;
            self.tx_home[i] = self.tx_home[last];
            self.mem.tx.swap(i, last);
            self.tx_len -= 1;
        }
    }

    /// Block `b` as the current transaction sees it.
    pub(crate) fn read_raw(&mut self, b: u32, buf: &mut [u8; BLOCK]) -> Result<()> {
        match self.tx_index(b) {
            Some(i) => buf.copy_from_slice(&self.mem.tx[i]),
            None => self.dev.read(b, buf)?,
        }
        Ok(())
    }

    /// Like read_raw, verifying blocks read from the device. Blocks in the
    /// write set were verified when loaded, or written by this transaction.
    pub(crate) fn read_checked(&mut self, b: u32, v: Verify, buf: &mut [u8; BLOCK]) -> Result<()> {
        if let Some(i) = self.tx_index(b) {
            buf.copy_from_slice(&self.mem.tx[i]);
            return Ok(());
        }
        self.dev.read(b, buf)?;
        verify(buf, b, v)
    }

    // Inodes.

    pub(crate) fn read_inode(&mut self, ino: u32) -> Result<Inode> {
        if ino == 0 || ino >= self.lay.inodes {
            return Err(Error::Stale);
        }
        let (b, off) = self.lay.inode_location(ino);
        let mut buf = [0u8; BLOCK];
        self.read_raw(b, &mut buf)?;
        Inode::decode(&buf[off..]).ok_or(Error::Corrupt(b))
    }

    fn write_inode(&mut self, ino: u32, i: &Inode) -> Result<()> {
        let (b, off) = self.lay.inode_location(ino);
        let blk = self.tx_load(b, Verify::None)?;
        i.encode(&mut blk[off..]);
        Ok(())
    }

    /// The inode behind a handle: in use, with generation `gen`.
    pub fn inode(&mut self, ino: u32, gen: u32) -> Result<Inode> {
        let i = self.read_inode(ino)?;
        if i.kind == KIND_FREE || i.gen != gen {
            return Err(Error::Stale);
        }
        Ok(i)
    }

    fn base_dir(&mut self, ino: u32, gen: u32) -> Result<()> {
        match self.inode(ino, gen)?.kind {
            KIND_DIR => Ok(()),
            _ => Err(Error::NotDir),
        }
    }

    fn alloc_inode(&mut self, kind: u8) -> Result<(u32, Inode)> {
        let mut buf = [0u8; BLOCK];
        for blk in 0..self.lay.inode_blocks {
            self.read_raw(self.lay.inode_start + blk, &mut buf)?;
            for k in 0..INODES_PER_BLOCK {
                let ino = blk * INODES_PER_BLOCK as u32 + k as u32;
                if ino == 0 || ino >= self.lay.inodes {
                    continue;
                }
                // Damaged inodes are never reused.
                let Some(old) = Inode::decode(&buf[k * INODE_SIZE..]) else {
                    continue;
                };
                if old.kind == KIND_FREE {
                    let gen = match old.gen.wrapping_add(1) {
                        0 => 1,
                        g => g,
                    };
                    let new = Inode {
                        kind,
                        nlink: 1,
                        ..Inode::free(gen)
                    };
                    self.write_inode(ino, &new)?;
                    return Ok((ino, new));
                }
            }
        }
        Err(Error::NoSpace)
    }

    /// Frees an inode's blocks and the inode, keeping its generation.
    fn release(&mut self, ino: u32, mut i: Inode) -> Result<()> {
        self.shrink(&mut i, 0)?;
        self.write_inode(ino, &Inode::free(i.gen))
    }

    // Blocks.

    fn alloc_block(&mut self) -> Result<u32> {
        let (start, end) = (self.lay.data_start, self.lay.blocks);
        let first = if (start..end).contains(&self.hint) {
            self.hint
        } else {
            start
        };
        let found = {
            let map = self.tx_load(self.lay.bitmap, Verify::Trailer)?;
            let mut b = first;
            let mut found = None;
            for _ in start..end {
                let (byte, bit) = (b as usize / 8, b % 8);
                if map[byte] & (1 << bit) == 0 {
                    map[byte] |= 1 << bit;
                    found = Some(b);
                    break;
                }
                b = if b + 1 == end { start } else { b + 1 };
            }
            found
        };
        let b = found.ok_or(Error::NoSpace)?;
        self.hint = b + 1;
        Ok(b)
    }

    fn free_block(&mut self, b: u32) -> Result<()> {
        if !self.lay.is_data(b) {
            return Err(Error::Corrupt(b));
        }
        let bitmap = self.lay.bitmap;
        let map = self.tx_load(bitmap, Verify::Trailer)?;
        let (byte, bit) = (b as usize / 8, b % 8);
        if map[byte] & (1 << bit) == 0 {
            return Err(Error::Corrupt(bitmap));
        }
        map[byte] &= !(1 << bit);
        self.tx_forget(b);
        Ok(())
    }

    /// Pointer to block `idx` of a file or directory (NONE for a hole).
    pub(crate) fn bmap(&mut self, i: &Inode, idx: usize) -> Result<Ptr> {
        if idx < DIRECT {
            return Ok(i.direct[idx]);
        }
        let j = idx - DIRECT;
        if j >= PTRS_PER_BLOCK {
            return Err(Error::TooBig);
        }
        if i.indirect.block == 0 {
            return Ok(Ptr::NONE);
        }
        let mut buf = [0u8; BLOCK];
        self.read_checked(i.indirect.block, Verify::Crc(i.indirect.crc), &mut buf)?;
        Ok(Ptr::get(&buf, j))
    }

    fn bmap_set(&mut self, i: &mut Inode, idx: usize, p: Ptr) -> Result<()> {
        if idx < DIRECT {
            i.direct[idx] = p;
            return Ok(());
        }
        let j = idx - DIRECT;
        if j >= PTRS_PER_BLOCK {
            return Err(Error::TooBig);
        }
        if i.indirect.block == 0 {
            if p.block == 0 {
                return Ok(());
            }
            let nb = self.alloc_block()?;
            self.tx_zero(nb)?;
            i.indirect = Ptr { block: nb, crc: 0 };
        }
        let ib = i.indirect;
        let (empty, crc) = {
            let buf = self.tx_load(ib.block, Verify::Crc(ib.crc))?;
            p.put(buf, j);
            (buf.iter().all(|&x| x == 0), crc32c(buf))
        };
        if empty {
            self.free_block(ib.block)?;
            i.indirect = Ptr::NONE;
        } else {
            i.indirect.crc = crc;
        }
        Ok(())
    }

    /// Applies `f` to block `idx` of a file or directory, allocating it
    /// (zero-filled) if it is a hole, and updates the pointer's checksum.
    /// With `whole`, `f` overwrites the block, so it is not read first.
    fn update_block(
        &mut self,
        i: &mut Inode,
        idx: usize,
        whole: bool,
        f: impl FnOnce(&mut [u8; BLOCK]),
    ) -> Result<()> {
        let p = self.bmap(i, idx)?;
        let block = if p.block == 0 {
            let nb = self.alloc_block()?;
            self.tx_zero(nb)?;
            nb
        } else {
            if whole {
                self.tx_zero(p.block)?;
            } else {
                self.tx_load(p.block, Verify::Crc(p.crc))?;
            }
            p.block
        };
        let crc = {
            let buf = self.tx_load(block, Verify::None)?;
            f(buf);
            crc32c(buf)
        };
        self.bmap_set(i, idx, Ptr { block, crc })
    }

    /// Frees the blocks wholly past `size` and zeroes the rest of the last
    /// block, so that bytes past the end of a file always read as zero.
    /// Does not change `i.size`.
    fn shrink(&mut self, i: &mut Inode, size: u64) -> Result<()> {
        let keep = size.div_ceil(BLOCK as u64) as usize;
        if i.indirect.block != 0 {
            let first = keep.saturating_sub(DIRECT);
            let ib = i.indirect;
            let mut victims = [0u32; PTRS_PER_BLOCK];
            let mut n = 0;
            let (empty, crc) = {
                let buf = self.tx_load(ib.block, Verify::Crc(ib.crc))?;
                for j in first..PTRS_PER_BLOCK {
                    let p = Ptr::get(buf, j);
                    if p.block != 0 {
                        victims[n] = p.block;
                        n += 1;
                        Ptr::NONE.put(buf, j);
                    }
                }
                (buf.iter().all(|&x| x == 0), crc32c(buf))
            };
            for &b in &victims[..n] {
                self.free_block(b)?;
            }
            if empty {
                self.free_block(ib.block)?;
                i.indirect = Ptr::NONE;
            } else {
                i.indirect.crc = crc;
            }
        }
        for idx in keep.min(DIRECT)..DIRECT {
            let b = i.direct[idx].block;
            if b != 0 {
                self.free_block(b)?;
                i.direct[idx] = Ptr::NONE;
            }
        }
        let tail = (size % BLOCK as u64) as usize;
        if tail != 0 && self.bmap(i, keep - 1)?.block != 0 {
            self.update_block(i, keep - 1, false, |b| b[tail..].fill(0))?;
        }
        Ok(())
    }

    // Directories and paths.

    fn dir_find(&mut self, d: &Inode, name: &[u8]) -> Result<Option<(usize, usize, DirEntry)>> {
        let mut buf = [0u8; BLOCK];
        for idx in 0..d.blocks_for_size() {
            let p = self.bmap(d, idx)?;
            if p.block == 0 {
                continue;
            }
            self.read_checked(p.block, Verify::Crc(p.crc), &mut buf)?;
            for s in 0..DIRENTS_PER_BLOCK {
                let e = DirEntry::decode(&buf[s * DIRENT_SIZE..]);
                if e.ino != 0 && e.name() == name {
                    return Ok(Some((idx, s, e)));
                }
            }
        }
        Ok(None)
    }

    fn dir_put(&mut self, d: &mut Inode, idx: usize, slot: usize, e: &DirEntry) -> Result<()> {
        self.update_block(d, idx, false, |b| e.encode(&mut b[slot * DIRENT_SIZE..]))
    }

    fn dir_add(&mut self, d: &mut Inode, e: &DirEntry) -> Result<()> {
        let mut buf = [0u8; BLOCK];
        let n = d.blocks_for_size();
        for idx in 0..n {
            let p = self.bmap(d, idx)?;
            if p.block == 0 {
                continue;
            }
            self.read_checked(p.block, Verify::Crc(p.crc), &mut buf)?;
            let free = (0..DIRENTS_PER_BLOCK).find(|&s| DirEntry::decode(&buf[s * DIRENT_SIZE..]).ino == 0);
            if let Some(s) = free {
                return self.dir_put(d, idx, s, e);
            }
        }
        if n >= MAX_FILE_BLOCKS {
            return Err(Error::NoSpace);
        }
        self.update_block(d, n, true, |b| e.encode(&mut b[..]))?;
        d.size += BLOCK as u64;
        Ok(())
    }

    fn dir_empty(&mut self, d: &Inode) -> Result<bool> {
        let mut buf = [0u8; BLOCK];
        for idx in 0..d.blocks_for_size() {
            let p = self.bmap(d, idx)?;
            if p.block == 0 {
                continue;
            }
            self.read_checked(p.block, Verify::Crc(p.crc), &mut buf)?;
            if (0..DIRENTS_PER_BLOCK).any(|s| DirEntry::decode(&buf[s * DIRENT_SIZE..]).ino != 0) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Resolves `path` from directory `base`, recording the directories
    /// passed through. Resolution is lexical: empty components and "." are
    /// skipped, ".." returns to the previous directory on the walk and may
    /// not go above `base`. A leading "/" is not special.
    fn walk(&mut self, base: u32, path: &[u8], w: &mut Walk) -> Result<()> {
        w.stack[0] = base;
        w.depth = 1;
        for comp in path.split(|&c| c == b'/') {
            match comp {
                b"" | b"." => {}
                b".." => {
                    if w.depth == 1 {
                        return Err(Error::Escapes);
                    }
                    w.depth -= 1;
                }
                name => {
                    if name.len() > NAME_MAX {
                        return Err(Error::NameTooLong);
                    }
                    if !valid_name(name) {
                        return Err(Error::Invalid);
                    }
                    let d = self.read_inode(w.top())?;
                    if d.kind != KIND_DIR {
                        return Err(Error::NotDir);
                    }
                    let e = self.dir_find(&d, name)?.ok_or(Error::NotFound)?.2;
                    if w.depth == MAX_DEPTH {
                        return Err(Error::NameTooLong);
                    }
                    w.stack[w.depth] = e.ino;
                    w.depth += 1;
                }
            }
        }
        Ok(())
    }

    fn resolve(&mut self, base: u32, path: &[u8]) -> Result<u32> {
        let mut w = Walk::new();
        self.walk(base, path, &mut w)?;
        Ok(w.top())
    }

    /// Resolves all but the last component, which must be a valid name.
    /// Returns the parent directory and that name.
    fn resolve_parent<'p>(&mut self, base: u32, path: &'p [u8], w: &mut Walk) -> Result<(u32, &'p [u8])> {
        let mut end = path.len();
        while end > 0 && path[end - 1] == b'/' {
            end -= 1;
        }
        let trimmed = &path[..end];
        let (dir, name) = match trimmed.iter().rposition(|&c| c == b'/') {
            Some(k) => (&trimmed[..k], &trimmed[k + 1..]),
            None => (&trimmed[..0], trimmed),
        };
        if name.len() > NAME_MAX {
            return Err(Error::NameTooLong);
        }
        if !valid_name(name) {
            return Err(Error::Invalid);
        }
        self.walk(base, dir, w)?;
        let parent = w.top();
        if self.read_inode(parent)?.kind != KIND_DIR {
            return Err(Error::NotDir);
        }
        Ok((parent, name))
    }

    // Operations. Handles are (inode, generation) pairs; path operations
    // take the directory the path is relative to.

    pub fn stat(&mut self, ino: u32, gen: u32) -> Result<Stat> {
        let i = self.inode(ino, gen)?;
        Ok(Stat {
            ino,
            gen,
            kind: i.kind,
            size: i.size,
        })
    }

    /// Opens (or creates) a file or directory. An empty path or "." names
    /// `base` itself. CREATE makes files only.
    pub fn open(&mut self, base: u32, gen: u32, path: &[u8], f: OpenFlags) -> Result<Stat> {
        self.base_dir(base, gen)?;
        if !f.create {
            let ino = self.resolve(base, path)?;
            let i = self.read_inode(ino)?;
            if f.directory && i.kind != KIND_DIR {
                return Err(Error::NotDir);
            }
            if f.trunc {
                if i.kind == KIND_DIR {
                    return Err(Error::IsDir);
                }
                self.truncate(ino, i.gen, 0)?;
            }
            return Ok(Stat {
                ino,
                gen: i.gen,
                kind: i.kind,
                size: if f.trunc { 0 } else { i.size },
            });
        }
        if f.directory {
            return Err(Error::Invalid);
        }
        self.txn(|fs| {
            let mut w = Walk::new();
            let (parent, name) = fs.resolve_parent(base, path, &mut w)?;
            let mut d = fs.read_inode(parent)?;
            if let Some((_, _, e)) = fs.dir_find(&d, name)? {
                if f.excl {
                    return Err(Error::Exists);
                }
                let mut i = fs.read_inode(e.ino)?;
                if f.trunc {
                    if i.kind == KIND_DIR {
                        return Err(Error::IsDir);
                    }
                    fs.shrink(&mut i, 0)?;
                    i.size = 0;
                    fs.write_inode(e.ino, &i)?;
                }
                return Ok(Stat {
                    ino: e.ino,
                    gen: i.gen,
                    kind: i.kind,
                    size: i.size,
                });
            }
            let (ino, i) = fs.alloc_inode(KIND_FILE)?;
            fs.dir_add(&mut d, &DirEntry::new(ino, KIND_FILE, name))?;
            fs.write_inode(parent, &d)?;
            Ok(Stat {
                ino,
                gen: i.gen,
                kind: KIND_FILE,
                size: 0,
            })
        })
    }

    pub fn mkdir(&mut self, base: u32, gen: u32, path: &[u8]) -> Result<Stat> {
        self.base_dir(base, gen)?;
        self.txn(|fs| {
            let mut w = Walk::new();
            let (parent, name) = fs.resolve_parent(base, path, &mut w)?;
            let mut d = fs.read_inode(parent)?;
            if fs.dir_find(&d, name)?.is_some() {
                return Err(Error::Exists);
            }
            let (ino, i) = fs.alloc_inode(KIND_DIR)?;
            fs.dir_add(&mut d, &DirEntry::new(ino, KIND_DIR, name))?;
            fs.write_inode(parent, &d)?;
            Ok(Stat {
                ino,
                gen: i.gen,
                kind: KIND_DIR,
                size: 0,
            })
        })
    }

    /// Removes a file or an empty directory.
    pub fn unlink(&mut self, base: u32, gen: u32, path: &[u8]) -> Result<()> {
        self.base_dir(base, gen)?;
        self.txn(|fs| {
            let mut w = Walk::new();
            let (parent, name) = fs.resolve_parent(base, path, &mut w)?;
            let mut d = fs.read_inode(parent)?;
            let (idx, slot, e) = fs.dir_find(&d, name)?.ok_or(Error::NotFound)?;
            let i = fs.read_inode(e.ino)?;
            if i.kind == KIND_DIR && !fs.dir_empty(&i)? {
                return Err(Error::NotEmpty);
            }
            fs.dir_put(&mut d, idx, slot, &DirEntry::EMPTY)?;
            fs.write_inode(parent, &d)?;
            fs.release(e.ino, i)
        })
    }

    /// Moves `from` to `to` (both relative to `base`) in one transaction.
    /// An existing file at `to` is replaced; an existing directory only by
    /// a directory, and only if empty. A directory cannot move into itself.
    pub fn rename(&mut self, base: u32, gen: u32, from: &[u8], to: &[u8]) -> Result<()> {
        self.base_dir(base, gen)?;
        self.txn(|fs| {
            let mut wf = Walk::new();
            let (fp, fname) = fs.resolve_parent(base, from, &mut wf)?;
            let mut wt = Walk::new();
            let (tp, tname) = fs.resolve_parent(base, to, &mut wt)?;
            let mut fdir = fs.read_inode(fp)?;
            let (fidx, fslot, fe) = fs.dir_find(&fdir, fname)?.ok_or(Error::NotFound)?;
            if fp == tp && fname == tname {
                return Ok(());
            }
            if fe.kind == KIND_DIR && wt.contains(fe.ino) {
                return Err(Error::Invalid);
            }
            let moved = DirEntry::new(fe.ino, fe.kind, tname);
            let victim = if fp == tp {
                let v = fs.rename_target(&mut fdir, &moved)?;
                fs.dir_put(&mut fdir, fidx, fslot, &DirEntry::EMPTY)?;
                fs.write_inode(fp, &fdir)?;
                v
            } else {
                let mut tdir = fs.read_inode(tp)?;
                let v = fs.rename_target(&mut tdir, &moved)?;
                fs.write_inode(tp, &tdir)?;
                fs.dir_put(&mut fdir, fidx, fslot, &DirEntry::EMPTY)?;
                fs.write_inode(fp, &fdir)?;
                v
            };
            match victim {
                Some((ino, i)) => fs.release(ino, i),
                None => Ok(()),
            }
        })
    }

    /// Puts `moved` into directory `d` under its name, replacing an entry
    /// of that name if the rules allow. Returns the replaced inode.
    fn rename_target(&mut self, d: &mut Inode, moved: &DirEntry) -> Result<Option<(u32, Inode)>> {
        let Some((idx, slot, te)) = self.dir_find(d, moved.name())? else {
            self.dir_add(d, moved)?;
            return Ok(None);
        };
        if te.ino == moved.ino {
            return Err(Error::Invalid);
        }
        let ti = self.read_inode(te.ino)?;
        if ti.kind == KIND_DIR {
            if moved.kind != KIND_DIR {
                return Err(Error::IsDir);
            }
            if !self.dir_empty(&ti)? {
                return Err(Error::NotEmpty);
            }
        } else if moved.kind == KIND_DIR {
            return Err(Error::NotDir);
        }
        self.dir_put(d, idx, slot, moved)?;
        Ok(Some((te.ino, ti)))
    }

    pub fn read(&mut self, ino: u32, gen: u32, off: u64, buf: &mut [u8]) -> Result<usize> {
        let i = self.inode(ino, gen)?;
        if i.kind != KIND_FILE {
            return Err(Error::IsDir);
        }
        if off >= i.size || buf.is_empty() {
            return Ok(0);
        }
        let end = i.size.min(off.saturating_add(buf.len() as u64));
        let mut tmp = [0u8; BLOCK];
        let mut pos = off;
        while pos < end {
            let idx = (pos / BLOCK as u64) as usize;
            let bo = (pos % BLOCK as u64) as usize;
            let n = (BLOCK - bo).min((end - pos) as usize);
            let dst = &mut buf[(pos - off) as usize..][..n];
            let p = self.bmap(&i, idx)?;
            if p.block == 0 {
                dst.fill(0);
            } else {
                self.read_checked(p.block, Verify::Crc(p.crc), &mut tmp)?;
                dst.copy_from_slice(&tmp[bo..bo + n]);
            }
            pos += n as u64;
        }
        Ok((end - off) as usize)
    }

    /// Writes `data` at `off`, extending the file as needed (a gap reads as
    /// zeros). Touches at most WRITE_BLOCKS_MAX blocks: a longer write is
    /// cut short and the count written returned.
    pub fn write(&mut self, ino: u32, gen: u32, off: u64, data: &[u8]) -> Result<usize> {
        let end = off
            .checked_add(data.len() as u64)
            .filter(|&e| e <= MAX_FILE_SIZE)
            .ok_or(Error::TooBig)?;
        let i = self.inode(ino, gen)?;
        if i.kind != KIND_FILE {
            return Err(Error::IsDir);
        }
        if data.is_empty() {
            return Ok(0);
        }
        let limit = (off / BLOCK as u64 + WRITE_BLOCKS_MAX as u64) * BLOCK as u64;
        let end = end.min(limit);
        self.txn(|fs| {
            let mut i = i;
            let mut pos = off;
            while pos < end {
                let idx = (pos / BLOCK as u64) as usize;
                let bo = (pos % BLOCK as u64) as usize;
                let n = (BLOCK - bo).min((end - pos) as usize);
                let src = &data[(pos - off) as usize..][..n];
                fs.update_block(&mut i, idx, n == BLOCK, |b| b[bo..bo + n].copy_from_slice(src))?;
                pos += n as u64;
            }
            i.size = i.size.max(end);
            fs.write_inode(ino, &i)?;
            Ok((end - off) as usize)
        })
    }

    pub fn truncate(&mut self, ino: u32, gen: u32, size: u64) -> Result<()> {
        if size > MAX_FILE_SIZE {
            return Err(Error::TooBig);
        }
        self.txn(|fs| {
            let mut i = fs.inode(ino, gen)?;
            if i.kind != KIND_FILE {
                return Err(Error::IsDir);
            }
            if size < i.size {
                fs.shrink(&mut i, size)?;
            }
            i.size = size;
            fs.write_inode(ino, &i)
        })
    }

    /// The first entry at or after position `cookie` (0 to start), and the
    /// cookie for the next call. None at the end.
    pub fn readdir(&mut self, ino: u32, gen: u32, cookie: u32) -> Result<Option<(DirEntry, u32)>> {
        let d = self.inode(ino, gen)?;
        if d.kind != KIND_DIR {
            return Err(Error::NotDir);
        }
        let total = d.blocks_for_size() * DIRENTS_PER_BLOCK;
        let mut buf = [0u8; BLOCK];
        let mut loaded = usize::MAX;
        let mut pos = cookie as usize;
        while pos < total {
            let idx = pos / DIRENTS_PER_BLOCK;
            if idx != loaded {
                let p = self.bmap(&d, idx)?;
                if p.block == 0 {
                    pos = (idx + 1) * DIRENTS_PER_BLOCK;
                    continue;
                }
                self.read_checked(p.block, Verify::Crc(p.crc), &mut buf)?;
                loaded = idx;
            }
            let e = DirEntry::decode(&buf[(pos % DIRENTS_PER_BLOCK) * DIRENT_SIZE..]);
            pos += 1;
            if e.ino != 0 {
                return Ok(Some((e, pos as u32)));
            }
        }
        Ok(None)
    }

    pub fn statfs(&mut self) -> Result<StatFs> {
        let lay = self.lay;
        let mut buf = [0u8; BLOCK];
        self.read_checked(lay.bitmap, Verify::Trailer, &mut buf)?;
        let free_blocks = (lay.data_start..lay.blocks)
            .filter(|&b| buf[b as usize / 8] & (1 << (b % 8)) == 0)
            .count() as u32;
        let mut free_inodes = 0;
        for blk in 0..lay.inode_blocks {
            self.read_raw(lay.inode_start + blk, &mut buf)?;
            for k in 0..INODES_PER_BLOCK {
                let ino = blk * INODES_PER_BLOCK as u32 + k as u32;
                let free = Inode::decode(&buf[k * INODE_SIZE..]).is_some_and(|i| i.kind == KIND_FREE);
                if ino != 0 && ino < lay.inodes && free {
                    free_inodes += 1;
                }
            }
        }
        Ok(StatFs {
            blocks: lay.blocks,
            free_blocks,
            inodes: lay.inodes - 1,
            free_inodes,
        })
    }
}
