//! Validation of statically linked RISC-V ELF64 executables.
//!
//! The kernel loads only images that pass every check here. Untrusted input:
//! malformed files produce errors, never panics or out-of-bounds reads.
//!
//! Accepted: ET_EXEC, EM_RISCV, little-endian, 64-bit, up to MAX_SEGMENTS
//! PT_LOAD segments. Rejected: dynamic linking (PT_INTERP, PT_DYNAMIC),
//! segments outside the user range, writable+executable segments, segments
//! sharing a page, entry point outside an executable segment.

use core::ops::Range;

pub const MAX_SEGMENTS: usize = 8;
pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const EHDR_LEN: usize = 64;
const PHDR_LEN: usize = 56;
const PAGE: usize = crate::PAGE_SIZE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfError {
    Truncated,
    BadMagic,
    Unsupported,
    BadProgramHeaders,
    TooManySegments,
    SegmentOutOfRange,
    SegmentFileRange,
    WritableAndExecutable,
    NoPermissions,
    OverlappingSegments,
    BadEntry,
    NoSegments,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Segment {
    pub vaddr: usize,
    pub memsz: usize,
    pub offset: usize,
    pub filesz: usize,
    pub flags: u32,
}

impl Segment {
    pub fn page_range(&self) -> Range<usize> {
        crate::align_down(self.vaddr, PAGE)..crate::align_up(self.vaddr + self.memsz, PAGE)
    }
}

#[derive(Debug)]
pub struct Image {
    pub entry: usize,
    segments: [Segment; MAX_SEGMENTS],
    count: usize,
}

impl Image {
    pub fn segments(&self) -> &[Segment] {
        &self.segments[..self.count]
    }
}

fn rd<const N: usize>(b: &[u8], off: usize) -> Result<[u8; N], ElfError> {
    let end = off.checked_add(N).ok_or(ElfError::Truncated)?;
    let s = b.get(off..end).ok_or(ElfError::Truncated)?;
    let mut a = [0; N];
    a.copy_from_slice(s);
    Ok(a)
}
fn u16_at(b: &[u8], off: usize) -> Result<u16, ElfError> {
    rd::<2>(b, off).map(u16::from_le_bytes)
}
fn u32_at(b: &[u8], off: usize) -> Result<u32, ElfError> {
    rd::<4>(b, off).map(u32::from_le_bytes)
}
fn u64_at(b: &[u8], off: usize) -> Result<usize, ElfError> {
    rd::<8>(b, off).map(|a| u64::from_le_bytes(a) as usize)
}

pub fn parse(file: &[u8], user: Range<usize>) -> Result<Image, ElfError> {
    if file.len() < EHDR_LEN {
        return Err(ElfError::Truncated);
    }
    if file[..4] != *b"\x7fELF" {
        return Err(ElfError::BadMagic);
    }
    // class 64, little-endian, ident version 1, executable, RISC-V, version 1
    if file[4] != 2 || file[5] != 1 || file[6] != 1 {
        return Err(ElfError::Unsupported);
    }
    if u16_at(file, 16)? != 2 || u16_at(file, 18)? != 0xf3 || u32_at(file, 20)? != 1 {
        return Err(ElfError::Unsupported);
    }
    let entry = u64_at(file, 24)?;
    let phoff = u64_at(file, 32)?;
    let phentsize = u16_at(file, 54)? as usize;
    let phnum = u16_at(file, 56)? as usize;
    if phentsize != PHDR_LEN {
        return Err(ElfError::BadProgramHeaders);
    }
    let ph_end = phnum
        .checked_mul(PHDR_LEN)
        .and_then(|n| n.checked_add(phoff))
        .ok_or(ElfError::BadProgramHeaders)?;
    if ph_end > file.len() {
        return Err(ElfError::BadProgramHeaders);
    }

    let mut img = Image {
        entry,
        segments: [Segment::default(); MAX_SEGMENTS],
        count: 0,
    };
    for i in 0..phnum {
        let ph = phoff + i * PHDR_LEN;
        let kind = u32_at(file, ph)?;
        if kind == PT_INTERP || kind == PT_DYNAMIC {
            return Err(ElfError::Unsupported);
        }
        if kind != PT_LOAD {
            continue;
        }
        let seg = Segment {
            flags: u32_at(file, ph + 4)?,
            offset: u64_at(file, ph + 8)?,
            vaddr: u64_at(file, ph + 16)?,
            filesz: u64_at(file, ph + 32)?,
            memsz: u64_at(file, ph + 40)?,
        };
        if seg.memsz == 0 {
            continue;
        }
        if seg.filesz > seg.memsz {
            return Err(ElfError::SegmentFileRange);
        }
        let file_end = seg
            .offset
            .checked_add(seg.filesz)
            .ok_or(ElfError::SegmentFileRange)?;
        if file_end > file.len() {
            return Err(ElfError::SegmentFileRange);
        }
        let vend = seg
            .vaddr
            .checked_add(seg.memsz)
            .ok_or(ElfError::SegmentOutOfRange)?;
        if seg.vaddr < user.start || vend > user.end {
            return Err(ElfError::SegmentOutOfRange);
        }
        if seg.flags & PF_W != 0 && seg.flags & PF_X != 0 {
            return Err(ElfError::WritableAndExecutable);
        }
        // Readable or executable; writable implies readable (Sv39 encoding).
        if seg.flags & (PF_R | PF_X) == 0 {
            return Err(ElfError::NoPermissions);
        }
        let slot = img
            .segments
            .get_mut(img.count)
            .ok_or(ElfError::TooManySegments)?;
        *slot = seg;
        img.count += 1;
    }
    if img.count == 0 {
        return Err(ElfError::NoSegments);
    }
    let segs = img.segments();
    for (i, a) in segs.iter().enumerate() {
        for b in &segs[i + 1..] {
            let (ra, rb) = (a.page_range(), b.page_range());
            if ra.start < rb.end && rb.start < ra.end {
                return Err(ElfError::OverlappingSegments);
            }
        }
    }
    if !segs
        .iter()
        .any(|s| s.flags & PF_X != 0 && (s.vaddr..s.vaddr + s.memsz).contains(&entry))
    {
        return Err(ElfError::BadEntry);
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const USER: Range<usize> = 0x20_0000_0000..0x40_0000_0000;
    const BASE: usize = 0x20_0000_0000;

    struct Seg(u32, usize, usize, usize, u32); // type, vaddr, filesz, memsz, flags

    /// Builds an ELF with the given program headers. Segment contents are
    /// placed after the headers, page-aligned.
    fn build(entry: usize, segs: &[Seg]) -> Vec<u8> {
        let phoff = EHDR_LEN;
        let data_start = 0x1000;
        let mut f = std::vec![0u8; data_start];
        f[..4].copy_from_slice(b"\x7fELF");
        f[4] = 2;
        f[5] = 1;
        f[6] = 1;
        f[16..18].copy_from_slice(&2u16.to_le_bytes());
        f[18..20].copy_from_slice(&0xf3u16.to_le_bytes());
        f[20..24].copy_from_slice(&1u32.to_le_bytes());
        f[24..32].copy_from_slice(&(entry as u64).to_le_bytes());
        f[32..40].copy_from_slice(&(phoff as u64).to_le_bytes());
        f[54..56].copy_from_slice(&(PHDR_LEN as u16).to_le_bytes());
        f[56..58].copy_from_slice(&(segs.len() as u16).to_le_bytes());
        let mut off = data_start;
        for (i, s) in segs.iter().enumerate() {
            let ph = phoff + i * PHDR_LEN;
            f[ph..ph + 4].copy_from_slice(&s.0.to_le_bytes());
            f[ph + 4..ph + 8].copy_from_slice(&s.4.to_le_bytes());
            f[ph + 8..ph + 16].copy_from_slice(&(off as u64).to_le_bytes());
            f[ph + 16..ph + 24].copy_from_slice(&(s.1 as u64).to_le_bytes());
            f[ph + 32..ph + 40].copy_from_slice(&(s.2 as u64).to_le_bytes());
            f[ph + 40..ph + 48].copy_from_slice(&(s.3 as u64).to_le_bytes());
            f.resize(off + s.2, 0xaa);
            off = crate::align_up(off + s.2, 0x1000);
        }
        f
    }

    fn typical() -> Vec<u8> {
        build(
            BASE + 0x10,
            &[
                Seg(PT_LOAD, BASE, 0x800, 0x800, PF_R | PF_X),
                Seg(PT_LOAD, BASE + 0x1000, 0x100, 0x100, PF_R),
                Seg(PT_LOAD, BASE + 0x2000, 0x10, 0x3000, PF_R | PF_W),
                Seg(0x6474_e551, 0, 0, 0, PF_R | PF_W), // PT_GNU_STACK: ignored
            ],
        )
    }

    #[test]
    fn accepts_typical_executable() {
        let img = parse(&typical(), USER).unwrap();
        assert_eq!(img.entry, BASE + 0x10);
        assert_eq!(img.segments().len(), 3);
        assert_eq!(img.segments()[2].page_range(), BASE + 0x2000..BASE + 0x5000);
    }

    #[test]
    fn header_checks() {
        assert_eq!(parse(&[], USER).unwrap_err(), ElfError::Truncated);
        let mut f = typical();
        f[0] = 0;
        assert_eq!(parse(&f, USER).unwrap_err(), ElfError::BadMagic);
        for (off, val) in [(4, 1u8), (5, 2), (18, 0x3e)] {
            let mut f = typical();
            f[off] = val;
            assert_eq!(
                parse(&f, USER).unwrap_err(),
                ElfError::Unsupported,
                "byte {off}"
            );
        }
        let mut f = typical();
        f[16] = 3; // ET_DYN
        assert_eq!(parse(&f, USER).unwrap_err(), ElfError::Unsupported);
        let mut f = typical();
        f[56..58].copy_from_slice(&0xffffu16.to_le_bytes());
        assert_eq!(parse(&f, USER).unwrap_err(), ElfError::BadProgramHeaders);
    }

    #[test]
    fn segment_policy() {
        let cases: &[(&[Seg], usize, ElfError)] = &[
            (
                &[Seg(PT_LOAD, BASE, 0x10, 0x10, PF_R | PF_W | PF_X)],
                BASE,
                ElfError::WritableAndExecutable,
            ),
            (
                &[Seg(PT_LOAD, BASE, 0x10, 0x10, PF_W)],
                BASE,
                ElfError::NoPermissions,
            ),
            (
                &[Seg(PT_LOAD, 0x8020_0000, 0x10, 0x10, PF_R | PF_X)],
                0x8020_0000,
                ElfError::SegmentOutOfRange,
            ),
            (
                &[Seg(PT_LOAD, USER.end - 0x10, 0x10, 0x20, PF_R | PF_X)],
                USER.end - 0x10,
                ElfError::SegmentOutOfRange,
            ),
            (
                &[Seg(PT_LOAD, usize::MAX - 0x10, 0x10, 0x20, PF_R | PF_X)],
                BASE,
                ElfError::SegmentOutOfRange,
            ),
            (
                &[Seg(PT_LOAD, BASE, 0x20, 0x10, PF_R | PF_X)],
                BASE,
                ElfError::SegmentFileRange,
            ),
            (
                &[
                    Seg(PT_LOAD, BASE, 0x10, 0x10, PF_R | PF_X),
                    Seg(PT_LOAD, BASE + 0x800, 0x10, 0x10, PF_R | PF_W),
                ],
                BASE,
                ElfError::OverlappingSegments,
            ),
            (
                &[Seg(PT_LOAD, BASE, 0x10, 0x10, PF_R)],
                BASE,
                ElfError::BadEntry,
            ),
            (
                &[Seg(PT_LOAD, BASE, 0x10, 0x10, PF_R | PF_X)],
                BASE + 0x10,
                ElfError::BadEntry,
            ),
            (
                &[Seg(PT_INTERP, BASE, 0x10, 0x10, PF_R)],
                BASE,
                ElfError::Unsupported,
            ),
            (
                &[Seg(PT_LOAD, BASE, 0, 0, PF_R | PF_X)],
                BASE,
                ElfError::NoSegments,
            ),
        ];
        for (i, (segs, entry, want)) in cases.iter().enumerate() {
            assert_eq!(
                parse(&build(*entry, segs), USER).unwrap_err(),
                *want,
                "case {i}"
            );
        }
        let nine: Vec<Seg> = (0..9)
            .map(|i| Seg(PT_LOAD, BASE + i * 0x1000, 0x10, 0x10, PF_R | PF_X))
            .collect();
        assert_eq!(
            parse(&build(BASE, &nine), USER).unwrap_err(),
            ElfError::TooManySegments
        );
    }

    #[test]
    fn file_range_past_end() {
        let mut f = typical();
        // First phdr's p_offset points past the end of the file.
        let ph = EHDR_LEN;
        let len = f.len() as u64;
        f[ph + 8..ph + 16].copy_from_slice(&len.to_le_bytes());
        assert_eq!(parse(&f, USER).unwrap_err(), ElfError::SegmentFileRange);
    }

    #[test]
    fn corruption_never_panics() {
        let base = typical();
        for i in 0..EHDR_LEN + 4 * PHDR_LEN {
            for mask in [0x01u8, 0x80, 0xff] {
                let mut f = base.clone();
                f[i] ^= mask;
                let _ = parse(&f, USER);
            }
        }
        for n in 0..base.len() {
            let _ = parse(&base[..n], USER);
        }
    }
}
