//! Minimal flattened device tree (DTB, version 17) reader.
//!
//! Extracts only what the kernel needs: RAM, reserved memory, timebase and the
//! base addresses of a few devices. The input is untrusted in the sense that a
//! malformed blob must produce an error, never a panic or an out-of-bounds
//! read; every read is bounds-checked and the walk advances at least four bytes
//! per token, so it terminates.
//!
//! Not handled: `ranges` translation (all buses are assumed to map 1:1, which
//! holds on QEMU virt), phandle resolution, overlays.

use crate::Region;

const MAGIC: u32 = 0xd00d_feed;
const HEADER_LEN: usize = 40;
const TOKEN_BEGIN_NODE: u32 = 1;
const TOKEN_END_NODE: u32 = 2;
const TOKEN_PROP: u32 = 3;
const TOKEN_NOP: u32 = 4;
const TOKEN_END: u32 = 9;
const MAX_DEPTH: usize = 16;
pub const MAX_REGIONS: usize = 16;
pub const MAX_VIRTIO: usize = 16;
/// Longest `/chosen/bootargs` accepted, without the terminating NUL.
pub const MAX_BOOTARGS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdtError {
    Truncated,
    BadMagic,
    BadVersion,
    BadOffset,
    BadToken(u32),
    BadString,
    BadCells,
    BadProperty,
    TooDeep,
    TooManyRegions,
    Unbalanced,
}

#[derive(Debug, Clone, Copy)]
pub struct RegionList {
    items: [Region; MAX_REGIONS],
    len: usize,
}

impl RegionList {
    const fn new() -> Self {
        RegionList {
            items: [Region { base: 0, size: 0 }; MAX_REGIONS],
            len: 0,
        }
    }

    fn push(&mut self, r: Region) -> Result<(), FdtError> {
        if r.size == 0 {
            return Ok(());
        }
        let slot = self
            .items
            .get_mut(self.len)
            .ok_or(FdtError::TooManyRegions)?;
        *slot = r;
        self.len += 1;
        Ok(())
    }

    pub fn as_slice(&self) -> &[Region] {
        &self.items[..self.len]
    }
}

/// A `virtio,mmio` transport: its register window and PLIC source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioMmio {
    pub region: Region,
    pub irq: u32,
}

/// What the kernel learns about the machine from the device tree.
#[derive(Debug, Clone, Copy)]
pub struct Platform {
    pub memory: RegionList,
    /// `/memreserve/` entries and children of `/reserved-memory`.
    pub reserved: RegionList,
    pub timebase_hz: Option<u64>,
    pub uart: Option<Region>,
    /// First cell of the UART node's `interrupts` property (its PLIC source).
    pub uart_irq: Option<u32>,
    pub test_device: Option<Region>,
    pub plic: Option<Region>,
    /// Size of the blob itself, so the kernel can reserve it.
    pub total_size: usize,
    virtio: [VirtioMmio; MAX_VIRTIO],
    virtio_count: usize,
    bootargs: [u8; MAX_BOOTARGS],
    bootargs_len: usize,
}

impl Platform {
    /// `virtio,mmio` nodes that have both `reg` and `interrupts`, in tree
    /// order.
    pub fn virtio(&self) -> &[VirtioMmio] {
        &self.virtio[..self.virtio_count]
    }

    /// The kernel command line (`/chosen/bootargs`), empty if absent.
    pub fn bootargs(&self) -> &[u8] {
        &self.bootargs[..self.bootargs_len]
    }
}

fn be32(b: &[u8], off: usize) -> Result<u32, FdtError> {
    let end = off.checked_add(4).ok_or(FdtError::Truncated)?;
    let s = b.get(off..end).ok_or(FdtError::Truncated)?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be64(b: &[u8], off: usize) -> Result<u64, FdtError> {
    let hi = be32(b, off)? as u64;
    let lo = be32(b, off.checked_add(4).ok_or(FdtError::Truncated)?)? as u64;
    Ok(hi << 32 | lo)
}

fn cstr(b: &[u8], off: usize) -> Result<&[u8], FdtError> {
    let rest = b.get(off..).ok_or(FdtError::BadString)?;
    let n = rest
        .iter()
        .position(|&c| c == 0)
        .ok_or(FdtError::BadString)?;
    Ok(&rest[..n])
}

fn align4(x: usize) -> Result<usize, FdtError> {
    x.checked_add(3).map(|v| v & !3).ok_or(FdtError::Truncated)
}

/// Reads the magic and `totalsize` fields. Lets a caller holding only a
/// pointer find out how many bytes to borrow before calling [`parse`].
pub fn total_size(header: &[u8]) -> Result<usize, FdtError> {
    if be32(header, 0)? != MAGIC {
        return Err(FdtError::BadMagic);
    }
    Ok(be32(header, 4)? as usize)
}

const COMPAT_UART: u8 = 1 << 0;
const COMPAT_TEST: u8 = 1 << 1;
const COMPAT_PLIC: u8 = 1 << 2;
const COMPAT_VIRTIO_MMIO: u8 = 1 << 3;

#[derive(Clone, Copy)]
struct Node<'a> {
    // Cell sizes this node declares for its children.
    addr_cells: u32,
    size_cells: u32,
    is_cpus: bool,
    is_reserved_memory: bool,
    is_chosen: bool,
    parent_is_cpus: bool,
    parent_is_reserved_memory: bool,
    is_memory: bool,
    compat: u8,
    reg: Option<&'a [u8]>,
    interrupts: Option<&'a [u8]>,
    timebase: Option<u64>,
    bootargs: Option<&'a [u8]>,
}

impl Node<'_> {
    const DEFAULT: Node<'static> = Node {
        addr_cells: 2,
        size_cells: 1,
        is_cpus: false,
        is_reserved_memory: false,
        is_chosen: false,
        parent_is_cpus: false,
        parent_is_reserved_memory: false,
        is_memory: false,
        compat: 0,
        reg: None,
        interrupts: None,
        timebase: None,
        bootargs: None,
    };
}

fn cell_count(value: &[u8]) -> Result<u32, FdtError> {
    if value.len() != 4 {
        return Err(FdtError::BadCells);
    }
    be32(value, 0)
}

fn for_each_reg(
    reg: Option<&[u8]>,
    addr_cells: u32,
    size_cells: u32,
    mut f: impl FnMut(Region) -> Result<(), FdtError>,
) -> Result<(), FdtError> {
    let Some(reg) = reg else { return Ok(()) };
    if !(1..=2).contains(&addr_cells) || size_cells > 2 {
        return Err(FdtError::BadCells);
    }
    let entry = (addr_cells + size_cells) as usize * 4;
    if reg.len() % entry != 0 {
        return Err(FdtError::BadCells);
    }
    for chunk in reg.chunks_exact(entry) {
        let base = match addr_cells {
            1 => be32(chunk, 0)? as u64,
            _ => be64(chunk, 0)?,
        };
        let off = addr_cells as usize * 4;
        let size = match size_cells {
            0 => 0,
            1 => be32(chunk, off)? as u64,
            _ => be64(chunk, off)?,
        };
        f(Region { base, size })?;
    }
    Ok(())
}

fn first_reg(reg: Option<&[u8]>, ac: u32, sc: u32) -> Result<Option<Region>, FdtError> {
    let mut first = None;
    for_each_reg(reg, ac, sc, |r| {
        if first.is_none() {
            first = Some(r);
        }
        Ok(())
    })?;
    Ok(first)
}

fn record(p: &mut Platform, node: &Node, parent: &Node) -> Result<(), FdtError> {
    let (ac, sc) = (parent.addr_cells, parent.size_cells);
    if node.is_memory {
        for_each_reg(node.reg, ac, sc, |r| p.memory.push(r))?;
    }
    if node.parent_is_reserved_memory {
        for_each_reg(node.reg, ac, sc, |r| p.reserved.push(r))?;
    }
    if node.compat & COMPAT_UART != 0 && p.uart.is_none() {
        p.uart = first_reg(node.reg, ac, sc)?;
        p.uart_irq = match node.interrupts {
            Some(v) if v.len() >= 4 => Some(be32(v, 0)?),
            _ => None,
        };
    }
    if node.compat & COMPAT_TEST != 0 && p.test_device.is_none() {
        p.test_device = first_reg(node.reg, ac, sc)?;
    }
    if node.compat & COMPAT_PLIC != 0 && p.plic.is_none() {
        p.plic = first_reg(node.reg, ac, sc)?;
    }
    if node.compat & COMPAT_VIRTIO_MMIO != 0 {
        let region = first_reg(node.reg, ac, sc)?;
        let irq = match node.interrupts {
            Some(v) if v.len() >= 4 => Some(be32(v, 0)?),
            _ => None,
        };
        if let (Some(region), Some(irq)) = (region, irq) {
            let slot = p
                .virtio
                .get_mut(p.virtio_count)
                .ok_or(FdtError::TooManyRegions)?;
            *slot = VirtioMmio { region, irq };
            p.virtio_count += 1;
        }
    }
    if node.is_chosen {
        if let Some(v) = node.bootargs {
            let s = v.split(|&c| c == 0).next().unwrap_or(&[]);
            let dst = p
                .bootargs
                .get_mut(..s.len())
                .ok_or(FdtError::BadProperty)?;
            dst.copy_from_slice(s);
            p.bootargs_len = s.len();
        }
    }
    if (node.is_cpus || node.parent_is_cpus) && p.timebase_hz.is_none() {
        p.timebase_hz = node.timebase;
    }
    Ok(())
}

pub fn parse(blob: &[u8]) -> Result<Platform, FdtError> {
    if blob.len() < HEADER_LEN {
        return Err(FdtError::Truncated);
    }
    let total = total_size(blob)?;
    if total < HEADER_LEN || total > blob.len() {
        return Err(FdtError::Truncated);
    }
    let blob = &blob[..total];
    if be32(blob, 20)? < 17 || be32(blob, 24)? > 17 {
        return Err(FdtError::BadVersion);
    }
    let section = |off_field: usize, len_field: usize| -> Result<&[u8], FdtError> {
        let off = be32(blob, off_field)? as usize;
        let len = be32(blob, len_field)? as usize;
        let end = off.checked_add(len).ok_or(FdtError::BadOffset)?;
        blob.get(off..end).ok_or(FdtError::BadOffset)
    };
    let structs = section(8, 36)?;
    let strings = section(12, 32)?;

    let mut p = Platform {
        memory: RegionList::new(),
        reserved: RegionList::new(),
        timebase_hz: None,
        uart: None,
        uart_irq: None,
        test_device: None,
        plic: None,
        total_size: total,
        virtio: [VirtioMmio {
            region: Region { base: 0, size: 0 },
            irq: 0,
        }; MAX_VIRTIO],
        virtio_count: 0,
        bootargs: [0; MAX_BOOTARGS],
        bootargs_len: 0,
    };

    let mut off = be32(blob, 16)? as usize;
    loop {
        let base = be64(blob, off)?;
        let size = be64(blob, off.checked_add(8).ok_or(FdtError::Truncated)?)?;
        if base == 0 && size == 0 {
            break;
        }
        p.reserved.push(Region { base, size })?;
        off += 16;
    }

    let mut stack = [Node::DEFAULT; MAX_DEPTH];
    let mut depth = 0usize;
    let mut pos = 0usize;
    loop {
        let token = be32(structs, pos)?;
        pos += 4;
        match token {
            TOKEN_BEGIN_NODE => {
                let name = cstr(structs, pos)?;
                pos = align4(pos + name.len() + 1)?;
                if depth == MAX_DEPTH {
                    return Err(FdtError::TooDeep);
                }
                let mut node = Node::DEFAULT;
                if depth == 1 {
                    node.is_cpus = name == b"cpus";
                    node.is_reserved_memory = name == b"reserved-memory";
                    node.is_chosen = name == b"chosen";
                }
                if depth > 0 {
                    node.parent_is_cpus = stack[depth - 1].is_cpus;
                    node.parent_is_reserved_memory = stack[depth - 1].is_reserved_memory;
                }
                stack[depth] = node;
                depth += 1;
            }
            TOKEN_END_NODE => {
                if depth == 0 {
                    return Err(FdtError::Unbalanced);
                }
                depth -= 1;
                if depth > 0 {
                    let (node, parent) = (stack[depth], stack[depth - 1]);
                    record(&mut p, &node, &parent)?;
                }
            }
            TOKEN_PROP => {
                let len = be32(structs, pos)? as usize;
                let name_off = be32(structs, pos + 4)? as usize;
                pos += 8;
                let end = pos.checked_add(len).ok_or(FdtError::Truncated)?;
                let value = structs.get(pos..end).ok_or(FdtError::Truncated)?;
                pos = align4(end)?;
                if depth == 0 {
                    return Err(FdtError::Unbalanced);
                }
                let node = &mut stack[depth - 1];
                match cstr(strings, name_off)? {
                    b"#address-cells" => node.addr_cells = cell_count(value)?,
                    b"#size-cells" => node.size_cells = cell_count(value)?,
                    b"device_type" => {
                        node.is_memory = value.split(|&c| c == 0).next() == Some(b"memory")
                    }
                    b"compatible" => {
                        for s in value.split(|&c| c == 0) {
                            node.compat |= match s {
                                b"ns16550a" => COMPAT_UART,
                                b"sifive,test0" => COMPAT_TEST,
                                b"riscv,plic0" | b"sifive,plic-1.0.0" => COMPAT_PLIC,
                                b"virtio,mmio" => COMPAT_VIRTIO_MMIO,
                                _ => 0,
                            };
                        }
                    }
                    b"reg" => node.reg = Some(value),
                    b"interrupts" => node.interrupts = Some(value),
                    b"bootargs" => node.bootargs = Some(value),
                    b"timebase-frequency" => {
                        node.timebase = Some(match len {
                            4 => be32(value, 0)? as u64,
                            8 => be64(value, 0)?,
                            _ => return Err(FdtError::BadProperty),
                        })
                    }
                    _ => {}
                }
            }
            TOKEN_NOP => {}
            TOKEN_END => {
                if depth != 0 {
                    return Err(FdtError::Unbalanced);
                }
                return Ok(p);
            }
            t => return Err(FdtError::BadToken(t)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const QEMU_VIRT: &[u8] = include_bytes!("../tests/fixtures/qemu-virt-128m.dtb");

    #[test]
    fn qemu_virt_fixture() {
        let p = parse(QEMU_VIRT).unwrap();
        assert_eq!(
            p.memory.as_slice(),
            &[Region {
                base: 0x8000_0000,
                size: 0x800_0000
            }]
        );
        assert_eq!(
            p.uart,
            Some(Region {
                base: 0x1000_0000,
                size: 0x100
            })
        );
        assert_eq!(
            p.test_device,
            Some(Region {
                base: 0x10_0000,
                size: 0x1000
            })
        );
        assert_eq!(p.plic.map(|r| r.base), Some(0x0c00_0000));
        assert_eq!(p.timebase_hz, Some(10_000_000));
        // QEMU's own tree has no reservations; OpenSBI adds them at boot.
        assert!(p.reserved.as_slice().is_empty());
        assert_eq!(p.total_size, QEMU_VIRT.len());
        // Eight virtio-mmio transports, 4 KiB apart from 0x10001000, each
        // on PLIC source 1..8 by position.
        assert_eq!(p.virtio().len(), 8);
        let mut bases: Vec<u64> = p.virtio().iter().map(|v| v.region.base).collect();
        bases.sort();
        assert_eq!(
            bases,
            (1..=8).map(|i| 0x1000_0000 + i * 0x1000).collect::<Vec<_>>()
        );
        for v in p.virtio() {
            assert_eq!(v.region.size, 0x1000);
            assert_eq!(v.irq as u64, (v.region.base - 0x1000_0000) / 0x1000);
        }
        assert!(p.bootargs().is_empty());
    }

    #[test]
    fn rejects_bad_magic_and_short_input() {
        let mut b = QEMU_VIRT.to_vec();
        b[0] ^= 1;
        assert_eq!(parse(&b).unwrap_err(), FdtError::BadMagic);
        assert_eq!(parse(&QEMU_VIRT[..39]).unwrap_err(), FdtError::Truncated);
        assert_eq!(parse(&[]).unwrap_err(), FdtError::Truncated);
    }

    #[test]
    fn every_truncation_is_rejected() {
        for n in 0..QEMU_VIRT.len() {
            assert!(parse(&QEMU_VIRT[..n]).is_err(), "accepted {n} bytes");
        }
    }

    #[test]
    fn section_offsets_out_of_range() {
        let mut b = QEMU_VIRT.to_vec();
        let len = b.len() as u32;
        b[8..12].copy_from_slice(&len.to_be_bytes());
        assert_eq!(parse(&b).unwrap_err(), FdtError::BadOffset);
        let mut b = QEMU_VIRT.to_vec();
        b[32..36].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(parse(&b).unwrap_err(), FdtError::BadOffset);
    }

    /// Bounded exhaustive robustness check: flipping any single byte of the
    /// blob must yield Ok or Err, never a panic or a hang.
    #[test]
    fn single_byte_corruption_never_panics() {
        for i in 0..QEMU_VIRT.len() {
            for mask in [0x01u8, 0x80, 0xff] {
                let mut b = QEMU_VIRT.to_vec();
                b[i] ^= mask;
                let _ = parse(&b);
            }
        }
    }

    /// Builds small DTBs for cases the QEMU fixture does not cover.
    struct Builder {
        structs: Vec<u8>,
        strings: Vec<u8>,
        rsv: Vec<(u64, u64)>,
    }

    impl Builder {
        fn new() -> Self {
            Builder {
                structs: Vec::new(),
                strings: Vec::new(),
                rsv: Vec::new(),
            }
        }
        fn word(&mut self, w: u32) -> &mut Self {
            self.structs.extend_from_slice(&w.to_be_bytes());
            self
        }
        fn begin(&mut self, name: &str) -> &mut Self {
            self.word(TOKEN_BEGIN_NODE);
            self.structs.extend_from_slice(name.as_bytes());
            self.structs.push(0);
            while !self.structs.len().is_multiple_of(4) {
                self.structs.push(0);
            }
            self
        }
        fn end(&mut self) -> &mut Self {
            self.word(TOKEN_END_NODE)
        }
        fn prop(&mut self, name: &str, value: &[u8]) -> &mut Self {
            let off = self.strings.len() as u32;
            self.strings.extend_from_slice(name.as_bytes());
            self.strings.push(0);
            self.word(TOKEN_PROP).word(value.len() as u32).word(off);
            self.structs.extend_from_slice(value);
            while !self.structs.len().is_multiple_of(4) {
                self.structs.push(0);
            }
            self
        }
        fn cells(&mut self, name: &str, cells: &[u32]) -> &mut Self {
            let v: Vec<u8> = cells.iter().flat_map(|c| c.to_be_bytes()).collect();
            self.prop(name, &v)
        }
        fn finish(&mut self) -> Vec<u8> {
            self.word(TOKEN_END);
            let rsv_off = HEADER_LEN;
            let rsv_len = (self.rsv.len() + 1) * 16;
            let struct_off = rsv_off + rsv_len;
            let strings_off = struct_off + self.structs.len();
            let total = strings_off + self.strings.len();
            let mut b = Vec::new();
            for w in [
                MAGIC,
                total as u32,
                struct_off as u32,
                strings_off as u32,
                rsv_off as u32,
                17,
                16,
                0,
                self.strings.len() as u32,
                self.structs.len() as u32,
            ] {
                b.extend_from_slice(&w.to_be_bytes());
            }
            for &(a, s) in self.rsv.iter().chain([(0, 0)].iter()) {
                b.extend_from_slice(&a.to_be_bytes());
                b.extend_from_slice(&s.to_be_bytes());
            }
            b.extend_from_slice(&self.structs);
            b.extend_from_slice(&self.strings);
            b
        }
    }

    #[test]
    fn virtio_nodes_and_bootargs() {
        let mut b = Builder::new();
        b.begin("")
            .cells("#address-cells", &[2])
            .cells("#size-cells", &[2])
            .begin("chosen")
            .prop("bootargs", b"fs.crash_after=7 quiet\0")
            .end()
            .begin("virtio_mmio@10002000")
            .prop("compatible", b"virtio,mmio\0")
            .cells("reg", &[0, 0x1000_2000, 0, 0x1000])
            .cells("interrupts", &[2])
            .end()
            // No interrupts: not usable, skipped.
            .begin("virtio_mmio@10003000")
            .prop("compatible", b"virtio,mmio\0")
            .cells("reg", &[0, 0x1000_3000, 0, 0x1000])
            .end()
            .end();
        let p = parse(&b.finish()).unwrap();
        assert_eq!(p.bootargs(), b"fs.crash_after=7 quiet");
        assert_eq!(
            p.virtio(),
            &[VirtioMmio {
                region: Region {
                    base: 0x1000_2000,
                    size: 0x1000
                },
                irq: 2
            }]
        );

        // bootargs longer than MAX_BOOTARGS are refused, not truncated.
        let long = std::vec![b'x'; MAX_BOOTARGS + 1];
        let mut b = Builder::new();
        b.begin("")
            .begin("chosen")
            .prop("bootargs", &long)
            .end()
            .end();
        assert_eq!(parse(&b.finish()).unwrap_err(), FdtError::BadProperty);
        // bootargs on another node are ignored.
        let mut b = Builder::new();
        b.begin("")
            .begin("soc")
            .prop("bootargs", b"nope\0")
            .end()
            .end();
        assert!(parse(&b.finish()).unwrap().bootargs().is_empty());
    }

    #[test]
    fn one_cell_addresses_reservations_and_cpu_timebase() {
        let mut b = Builder::new();
        b.rsv.push((0x8000_0000, 0x1000));
        b.begin("")
            .cells("#address-cells", &[1])
            .cells("#size-cells", &[1])
            .begin("memory@40000000")
            .prop("device_type", b"memory\0")
            .cells("reg", &[0x4000_0000, 0x100_0000, 0x6000_0000, 0x10_0000])
            .end()
            .begin("reserved-memory")
            .cells("#address-cells", &[1])
            .cells("#size-cells", &[1])
            .begin("fw@40000000")
            .cells("reg", &[0x4000_0000, 0x2_0000])
            .end()
            .end()
            .begin("cpus")
            .cells("#address-cells", &[1])
            .cells("#size-cells", &[0])
            .begin("cpu@0")
            .cells("reg", &[0])
            .cells("timebase-frequency", &[1_000_000])
            .end()
            .end()
            .begin("uart@9000000")
            .prop("compatible", b"vendor,thing\0ns16550a\0")
            .cells("reg", &[0x0900_0000, 0x1000])
            .end()
            .end();
        let p = parse(&b.finish()).unwrap();
        assert_eq!(
            p.memory.as_slice(),
            &[
                Region {
                    base: 0x4000_0000,
                    size: 0x100_0000
                },
                Region {
                    base: 0x6000_0000,
                    size: 0x10_0000
                },
            ]
        );
        assert_eq!(
            p.reserved.as_slice(),
            &[
                Region {
                    base: 0x8000_0000,
                    size: 0x1000
                },
                Region {
                    base: 0x4000_0000,
                    size: 0x2_0000
                },
            ]
        );
        assert_eq!(p.timebase_hz, Some(1_000_000));
        assert_eq!(
            p.uart,
            Some(Region {
                base: 0x0900_0000,
                size: 0x1000
            })
        );
        assert_eq!(p.test_device, None);
    }

    #[test]
    fn malformed_structure() {
        // END_NODE with nothing open.
        let mut b = Builder::new();
        b.end();
        assert_eq!(parse(&b.finish()).unwrap_err(), FdtError::Unbalanced);
        // Node left open at END.
        let mut b = Builder::new();
        b.begin("");
        assert_eq!(parse(&b.finish()).unwrap_err(), FdtError::Unbalanced);
        // Unknown token.
        let mut b = Builder::new();
        b.begin("").word(7);
        assert_eq!(parse(&b.finish()).unwrap_err(), FdtError::BadToken(7));
        // reg length not a multiple of the entry size (default cells 2 + 1).
        let mut b = Builder::new();
        b.begin("")
            .begin("memory")
            .prop("device_type", b"memory\0")
            .cells("reg", &[0, 0x8000_0000])
            .end()
            .end();
        assert_eq!(parse(&b.finish()).unwrap_err(), FdtError::BadCells);
        // #address-cells of 3 is not supported.
        let mut b = Builder::new();
        b.begin("")
            .cells("#address-cells", &[3])
            .begin("memory")
            .prop("device_type", b"memory\0")
            .cells("reg", &[0, 0, 0, 1])
            .end()
            .end();
        assert_eq!(parse(&b.finish()).unwrap_err(), FdtError::BadCells);
    }

    #[test]
    fn nesting_limit() {
        let mut b = Builder::new();
        for _ in 0..MAX_DEPTH {
            b.begin("n");
        }
        for _ in 0..MAX_DEPTH {
            b.end();
        }
        assert!(parse(&b.finish()).is_ok());
        let mut b = Builder::new();
        for _ in 0..=MAX_DEPTH {
            b.begin("n");
        }
        assert_eq!(parse(&b.finish()).unwrap_err(), FdtError::TooDeep);
    }

    #[test]
    fn region_list_capacity() {
        let mut b = Builder::new();
        b.begin("")
            .cells("#address-cells", &[2])
            .cells("#size-cells", &[2])
            .begin("memory")
            .prop("device_type", b"memory\0");
        let cells: Vec<u32> = (0..=MAX_REGIONS as u32)
            .flat_map(|i| [i, 0, 0, 0x1000])
            .collect();
        b.cells("reg", &cells).end().end();
        assert_eq!(parse(&b.finish()).unwrap_err(), FdtError::TooManyRegions);
    }
}
