//! On-disk structures of format version 1 and their encodings. All integers
//! are little-endian. docs/fs.md describes the format.

use crate::crc32c;

pub const BLOCK: usize = 4096;
pub const MAGIC: [u8; 8] = *b"STRATAFS";
pub const VERSION: u32 = 1;

/// Blocks a transaction may change; also the log's capacity.
pub const TX_MAX: usize = 16;
/// Data blocks one `write` call may touch; longer writes are cut short so
/// that a write fits one transaction with its metadata.
pub const WRITE_BLOCKS_MAX: usize = 8;

pub const INODE_SIZE: usize = 128;
pub const INODES_PER_BLOCK: usize = BLOCK / INODE_SIZE;
pub const MAX_INODES: u32 = 4096;
pub const DIRECT: usize = 12;
/// (block, crc) pairs in an indirect block.
pub const PTRS_PER_BLOCK: usize = BLOCK / 8;
pub const MAX_FILE_BLOCKS: usize = DIRECT + PTRS_PER_BLOCK;
pub const MAX_FILE_SIZE: u64 = (MAX_FILE_BLOCKS * BLOCK) as u64;

pub const DIRENT_SIZE: usize = 64;
pub const DIRENTS_PER_BLOCK: usize = BLOCK / DIRENT_SIZE;
pub const NAME_MAX: usize = DIRENT_SIZE - 6;
const _: () = assert!(NAME_MAX == kcore::abi::fs::NAME_MAX);

/// Bits in the one bitmap block (its last 4 bytes are a checksum). This
/// bounds the filesystem at 32736 blocks, just under 128 MiB.
pub const MAX_BLOCKS: u32 = ((BLOCK - 4) * 8) as u32;
pub const MIN_BLOCKS: u32 = 48;

pub const ROOT_INO: u32 = kcore::abi::fs::ROOT_INO;
pub const ROOT_GEN: u32 = kcore::abi::fs::ROOT_GEN;

pub const KIND_FREE: u8 = 0;
pub const KIND_FILE: u8 = kcore::abi::fs::KIND_FILE;
pub const KIND_DIR: u8 = kcore::abi::fs::KIND_DIR;

fn get32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn get64(b: &[u8], off: usize) -> u64 {
    get32(b, off) as u64 | (get32(b, off + 4) as u64) << 32
}

fn put32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// Metadata blocks with a trailer (superblock, log header, bitmap) keep a
/// CRC-32C of their first 4092 bytes in the last four.
pub fn trailer_ok(b: &[u8; BLOCK]) -> bool {
    crc32c(&b[..BLOCK - 4]) == get32(b, BLOCK - 4)
}

pub fn set_trailer(b: &mut [u8; BLOCK]) {
    let c = crc32c(&b[..BLOCK - 4]);
    put32(b, BLOCK - 4, c);
}

/// Where everything is, derived from the size of the filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub blocks: u32,
    pub inodes: u32,
    pub log_start: u32,
    pub inode_start: u32,
    pub inode_blocks: u32,
    pub bitmap: u32,
    pub data_start: u32,
}

impl Layout {
    /// Superblock, log header and TX_MAX log blocks, an inode table with one
    /// inode per 4 blocks (32 to MAX_INODES, whole blocks), the bitmap,
    /// then data.
    pub fn new(blocks: u32) -> Option<Layout> {
        if !(MIN_BLOCKS..=MAX_BLOCKS).contains(&blocks) {
            return None;
        }
        let per = INODES_PER_BLOCK as u32;
        let inodes = (blocks / 4).clamp(32, MAX_INODES).div_ceil(per) * per;
        let log_start = 1;
        let inode_start = log_start + 1 + TX_MAX as u32;
        let inode_blocks = inodes / per;
        let bitmap = inode_start + inode_blocks;
        let data_start = bitmap + 1;
        (data_start + 16 <= blocks).then_some(Layout {
            blocks,
            inodes,
            log_start,
            inode_start,
            inode_blocks,
            bitmap,
            data_start,
        })
    }

    pub fn inode_location(&self, ino: u32) -> (u32, usize) {
        (
            self.inode_start + ino / INODES_PER_BLOCK as u32,
            (ino as usize % INODES_PER_BLOCK) * INODE_SIZE,
        )
    }

    pub fn is_data(&self, b: u32) -> bool {
        b >= self.data_start && b < self.blocks
    }
}

/// Block 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Superblock {
    pub layout: Layout,
}

impl Superblock {
    pub fn encode(&self, b: &mut [u8; BLOCK]) {
        b.fill(0);
        let l = &self.layout;
        b[0..8].copy_from_slice(&MAGIC);
        put32(b, 8, VERSION);
        put32(b, 12, BLOCK as u32);
        put32(b, 16, l.blocks);
        put32(b, 20, l.inodes);
        put32(b, 24, l.log_start);
        put32(b, 28, TX_MAX as u32);
        put32(b, 32, l.inode_start);
        put32(b, 36, l.inode_blocks);
        put32(b, 40, l.bitmap);
        put32(b, 44, l.data_start);
        put32(b, 48, ROOT_INO);
        set_trailer(b);
    }

    /// Checks the magic, version, checksum, and that every field is the
    /// layout this version derives from the block count.
    pub fn decode(b: &[u8; BLOCK]) -> Option<Superblock> {
        if b[0..8] != MAGIC || get32(b, 8) != VERSION || !trailer_ok(b) {
            return None;
        }
        let l = Layout::new(get32(b, 16))?;
        let stored = [
            get32(b, 12),
            get32(b, 20),
            get32(b, 24),
            get32(b, 28),
            get32(b, 32),
            get32(b, 36),
            get32(b, 40),
            get32(b, 44),
            get32(b, 48),
        ];
        let want = [
            BLOCK as u32,
            l.inodes,
            l.log_start,
            TX_MAX as u32,
            l.inode_start,
            l.inode_blocks,
            l.bitmap,
            l.data_start,
            ROOT_INO,
        ];
        (stored == want).then_some(Superblock { layout: l })
    }
}

/// A block pointer with the CRC-32C of the block it points to. Block 0
/// means none (a hole, or no indirect block).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ptr {
    pub block: u32,
    pub crc: u32,
}

impl Ptr {
    pub const NONE: Ptr = Ptr { block: 0, crc: 0 };

    pub fn get(b: &[u8], i: usize) -> Ptr {
        Ptr {
            block: get32(b, i * 8),
            crc: get32(b, i * 8 + 4),
        }
    }

    pub fn put(self, b: &mut [u8], i: usize) {
        put32(b, i * 8, self.block);
        put32(b, i * 8 + 4, self.crc);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inode {
    pub kind: u8,
    pub nlink: u16,
    /// Bumped each time the inode is allocated, so handles to a deleted
    /// file do not reach its successor.
    pub gen: u32,
    pub size: u64,
    pub direct: [Ptr; DIRECT],
    pub indirect: Ptr,
}

impl Inode {
    pub const fn free(gen: u32) -> Inode {
        Inode {
            kind: KIND_FREE,
            nlink: 0,
            gen,
            size: 0,
            direct: [Ptr::NONE; DIRECT],
            indirect: Ptr::NONE,
        }
    }

    /// Layout: kind u8, pad u8, nlink u16, gen u32, size u64, 12 direct
    /// pointers, the indirect pointer, 4 reserved bytes, then a CRC-32C of
    /// the first 124 bytes.
    pub fn encode(&self, b: &mut [u8]) {
        let b = &mut b[..INODE_SIZE];
        b.fill(0);
        b[0] = self.kind;
        b[2..4].copy_from_slice(&self.nlink.to_le_bytes());
        put32(b, 4, self.gen);
        put64(b, 8, self.size);
        for (i, p) in self.direct.iter().enumerate() {
            p.put(&mut b[16..], i);
        }
        self.indirect.put(&mut b[112..], 0);
        let c = crc32c(&b[..124]);
        put32(b, 124, c);
    }

    /// None if the checksum does not match.
    pub fn decode(b: &[u8]) -> Option<Inode> {
        let b = &b[..INODE_SIZE];
        if crc32c(&b[..124]) != get32(b, 124) {
            return None;
        }
        let mut direct = [Ptr::NONE; DIRECT];
        for (i, p) in direct.iter_mut().enumerate() {
            *p = Ptr::get(&b[16..], i);
        }
        Some(Inode {
            kind: b[0],
            nlink: u16::from_le_bytes([b[2], b[3]]),
            gen: get32(b, 4),
            size: get64(b, 8),
            direct,
            indirect: Ptr::get(&b[112..], 0),
        })
    }

    pub fn blocks_for_size(&self) -> usize {
        self.size.div_ceil(BLOCK as u64) as usize
    }
}

/// A directory entry: inode (0 = empty slot), kind, name length, name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirEntry {
    pub ino: u32,
    pub kind: u8,
    len: u8,
    name: [u8; NAME_MAX],
}

impl DirEntry {
    pub const EMPTY: DirEntry = DirEntry {
        ino: 0,
        kind: 0,
        len: 0,
        name: [0; NAME_MAX],
    };

    pub fn new(ino: u32, kind: u8, name: &[u8]) -> DirEntry {
        let mut n = [0; NAME_MAX];
        n[..name.len()].copy_from_slice(name);
        DirEntry {
            ino,
            kind,
            len: name.len() as u8,
            name: n,
        }
    }

    pub fn name(&self) -> &[u8] {
        &self.name[..(self.len as usize).min(NAME_MAX)]
    }

    /// Whether the stored length and name are acceptable (see valid_name).
    pub fn well_formed(&self) -> bool {
        (self.len as usize) <= NAME_MAX && valid_name(self.name())
    }

    pub fn encode(&self, b: &mut [u8]) {
        let b = &mut b[..DIRENT_SIZE];
        b.fill(0);
        put32(b, 0, self.ino);
        b[4] = self.kind;
        b[5] = self.len;
        b[6..6 + NAME_MAX].copy_from_slice(&self.name);
    }

    pub fn decode(b: &[u8]) -> DirEntry {
        let mut name = [0; NAME_MAX];
        name.copy_from_slice(&b[6..6 + NAME_MAX]);
        DirEntry {
            ino: get32(b, 0),
            kind: b[4],
            len: b[5],
            name,
        }
    }
}

/// A file name: 1..=NAME_MAX bytes, no '/' or NUL, not "." or "..".
pub fn valid_name(n: &[u8]) -> bool {
    !n.is_empty()
        && n.len() <= NAME_MAX
        && n != b"."
        && n != b".."
        && !n.iter().any(|&c| c == b'/' || c == 0)
}

const LOG_MAGIC: u32 = 0x474f_4c53; // "SLOG"

/// The log header: which home block each logged block belongs to, with the
/// logged block's CRC-32C. A header with a valid trailer and count > 0 is
/// the commit record of a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogHeader {
    pub seq: u64,
    pub count: usize,
    pub entries: [Ptr; TX_MAX],
}

impl LogHeader {
    pub fn encode(&self, b: &mut [u8; BLOCK]) {
        b.fill(0);
        put32(b, 0, LOG_MAGIC);
        put32(b, 4, self.count as u32);
        put64(b, 8, self.seq);
        for (i, e) in self.entries[..self.count].iter().enumerate() {
            e.put(&mut b[16..], i);
        }
        set_trailer(b);
    }

    pub fn decode(b: &[u8; BLOCK]) -> Option<LogHeader> {
        if !trailer_ok(b) || get32(b, 0) != LOG_MAGIC {
            return None;
        }
        let count = get32(b, 4) as usize;
        if count > TX_MAX {
            return None;
        }
        let mut entries = [Ptr::NONE; TX_MAX];
        for (i, e) in entries[..count].iter_mut().enumerate() {
            *e = Ptr::get(&b[16..], i);
        }
        Some(LogHeader {
            seq: get64(b, 8),
            count,
            entries,
        })
    }
}
