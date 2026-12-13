//! The user/kernel ABI, shared by the kernel and `user/ulib`.
//! Documented in docs/abi.md; changing a value here is an ABI break.

/// User virtual addresses are confined to `[USER_BASE, USER_TOP)`, which is
/// Sv39 root slots 128..256. The kernel maps nothing there.
pub const USER_BASE: usize = 0x20_0000_0000;
pub const USER_TOP: usize = 0x40_0000_0000;
pub const USER_ROOT_SLOTS: core::ops::Range<usize> = 128..256;

/// The initial user stack occupies `[USER_STACK_TOP - USER_STACK_SIZE,
/// USER_STACK_TOP)`. The page above and the page below are left unmapped.
pub const USER_STACK_TOP: usize = USER_TOP - 0x1000;
pub const USER_STACK_SIZE: usize = 32 * 1024;

/// Handle of the i-th initial capability (slots are filled in order, first
/// generation). By convention slot 0 is the console endpoint (SEND) for
/// ordinary programs.
pub const fn initial_handle(i: usize) -> usize {
    1 << 16 | i
}
pub const STDOUT: usize = initial_handle(0);

/// Syscall numbers, passed in a7. Arguments in a0..a5, results in a0..a3.
pub mod sys {
    /// exit(code: i32) -> !
    pub const EXIT: usize = 0;
    /// console_write(debuglog, ptr, len) -> len. Needs a DebugLog capability
    /// with WRITE. Writes straight to the kernel's debug console.
    pub const CONSOLE_WRITE: usize = 1;
    pub const YIELD: usize = 2;
    pub const GETPID: usize = 3;
    pub const CLOCK_US: usize = 4;

    /// cap_info(h) -> kind; a1 = rights, a2 = badge
    pub const CAP_INFO: usize = 10;
    /// cap_derive(h, rights, badge) -> new handle in the caller's table.
    /// badge 0 keeps the source badge.
    pub const CAP_DERIVE: usize = 11;
    pub const CAP_DELETE: usize = 12;
    /// cap_revoke(h) -> number of descendants deleted
    pub const CAP_REVOKE: usize = 13;

    /// send(ep, buf, len, cap, flags) -> 0. Blocks until a receiver takes the
    /// message. `cap` (0 for none) is copied (needs GRANT) or, with
    /// SEND_MOVE, moved to the receiver. EPIPE if no capability that can
    /// receive on the endpoint is left.
    ///
    /// On a reply capability, answers the call it belongs to: never blocks,
    /// and consumes the reply capability unless it fails.
    pub const SEND: usize = 20;
    /// recv(ep, buf, maxlen) -> len; a1 = badge or notification bits,
    /// a2 = received capability handle or 0, a3 = RECV_MESSAGE or
    /// RECV_NOTIFICATION, a4 = reply capability if the sender used `call`,
    /// else 0. Blocks.
    pub const RECV: usize = 21;
    /// notify_signal(n, bits) -> 0
    pub const NOTIFY_SIGNAL: usize = 22;
    /// notify_wait(n) -> bits (non-zero). Blocks.
    pub const NOTIFY_WAIT: usize = 23;
    /// notify_bind(n) -> 0. While bound, the caller's `recv` on any endpoint
    /// also returns when the notification is signalled.
    pub const NOTIFY_BIND: usize = 24;
    /// call(ep, buf, len, cap, flags, bufsize) -> reply length; a1 = 0,
    /// a2 = capability sent with the reply or 0, a3 = RECV_MESSAGE.
    /// Sends like `send`, then waits for the answer, which overwrites
    /// `buf` (up to `bufsize` bytes, at most IPC_MAX). The receiver gets a
    /// reply capability with the message. EPIPE if it deletes that
    /// capability or exits without answering.
    pub const CALL: usize = 25;

    /// irq_ack(irq) -> 0. Re-enables the interrupt line after handling.
    pub const IRQ_ACK: usize = 30;
    /// map_device(dev, vaddr) -> physical address of the region. Maps the
    /// device memory (registers or a DMA buffer) at vaddr.
    pub const MAP_DEVICE: usize = 31;
}

pub const SEND_MOVE: usize = 1;
pub const RECV_MESSAGE: usize = 0;
pub const RECV_NOTIFICATION: usize = 1;
/// Largest IPC payload in bytes.
pub const IPC_MAX: usize = 256;

/// Capability kinds as returned by cap_info.
pub mod kind {
    pub const ENDPOINT: usize = 1;
    pub const NOTIFICATION: usize = 2;
    pub const DEVICE_MEMORY: usize = 3;
    pub const IRQ: usize = 4;
    pub const DEBUG_LOG: usize = 5;
    pub const REPLY: usize = 6;
}

/// Rights bits (same as kcore::cap::Rights).
pub mod rights {
    pub const READ: usize = 1 << 0;
    pub const WRITE: usize = 1 << 1;
    pub const SEND: usize = 1 << 2;
    pub const RECV: usize = 1 << 3;
    pub const GRANT: usize = 1 << 4;
}

/// Error results are small negative numbers.
pub mod err {
    pub const ENOSYS: isize = -1;
    pub const EFAULT: isize = -2;
    pub const EINVAL: isize = -3;
    /// Handle 0 or slot index out of range.
    pub const EBADH: isize = -4;
    /// Handle names a deleted, moved or revoked capability.
    pub const ESTALE: isize = -5;
    /// Capability is for a different kind of object.
    pub const EKIND: isize = -6;
    /// Missing right, attempted amplification, or copy without GRANT.
    pub const EPERM: isize = -7;
    /// Capability table or kernel object table full.
    pub const ENOSPC: isize = -8;
    /// Resource already in use (e.g. notification already bound).
    pub const EBUSY: isize = -9;
    /// The other side is gone: nothing can receive on the endpoint any
    /// more, or a call's reply capability was deleted or its holder exited.
    pub const EPIPE: isize = -10;

    // Errors returned by services (the filesystem), numbered after the
    // kernel's so that one code means one thing everywhere.
    pub const ENOENT: isize = -11;
    pub const EEXIST: isize = -12;
    pub const ENOTDIR: isize = -13;
    pub const EISDIR: isize = -14;
    pub const ENOTEMPTY: isize = -15;
    pub const ENAMETOOLONG: isize = -16;
    /// Device error, or data that failed its checksum.
    pub const EIO: isize = -17;
    /// The filesystem is mounted read-only.
    pub const EROFS: isize = -18;
    /// Write or truncate past the largest file size.
    pub const EFBIG: isize = -19;
    /// Malformed request.
    pub const EBADMSG: isize = -20;

    /// Short description of an error code.
    pub fn name(e: isize) -> &'static str {
        match e {
            ENOSYS => "no such system call",
            EFAULT => "bad address",
            EINVAL => "invalid argument",
            EBADH => "bad handle",
            ESTALE => "stale handle",
            EKIND => "wrong kind of capability",
            EPERM => "permission denied",
            ENOSPC => "no space left",
            EBUSY => "busy",
            EPIPE => "peer gone",
            ENOENT => "no such file or directory",
            EEXIST => "already exists",
            ENOTDIR => "not a directory",
            EISDIR => "is a directory",
            ENOTEMPTY => "directory not empty",
            ENAMETOOLONG => "name too long",
            EIO => "I/O error",
            EROFS => "read-only filesystem",
            EFBIG => "file too large",
            EBADMSG => "bad request",
            _ => "unknown error",
        }
    }
}

/// The filesystem service's protocol (docs/fs.md).
///
/// A handle is a send-only capability to the fs endpoint whose badge names a
/// file or directory (inode number and generation) and the rights it
/// grants. Badges are set by whoever derives the capability, so clients
/// cannot forge or widen them. Requests are `call`s on a handle; a reply
/// may carry a new handle.
pub mod fs {
    use super::IPC_MAX;

    /// Handle rights.
    pub const R: u8 = 1;
    pub const W: u8 = 2;
    pub const RW: u8 = R | W;

    pub const ROOT_INO: u32 = 1;
    /// The root directory's inode generation, fixed by the format.
    pub const ROOT_GEN: u32 = 1;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Handle {
        pub ino: u32,
        pub gen: u32,
        pub dir: bool,
        pub rights: u8,
    }

    impl Handle {
        /// Layout: rights in bits 0..2, directory flag in bit 2, inode in
        /// bits 3..32, generation in bits 32..64. Never 0 for a valid inode.
        pub const fn badge(&self) -> u64 {
            (self.gen as u64) << 32
                | (self.ino as u64 & 0x1fff_ffff) << 3
                | if self.dir { 4 } else { 0 }
                | (self.rights & RW) as u64
        }

        pub const fn from_badge(b: u64) -> Option<Handle> {
            let ino = ((b >> 3) & 0x1fff_ffff) as u32;
            if ino == 0 {
                return None;
            }
            Some(Handle {
                ino,
                gen: (b >> 32) as u32,
                dir: b & 4 != 0,
                rights: (b & 3) as u8,
            })
        }
    }

    /// Badge for a handle to the root directory.
    pub const fn root(rights: u8) -> u64 {
        Handle {
            ino: ROOT_INO,
            gen: ROOT_GEN,
            dir: true,
            rights,
        }
        .badge()
    }

    // Operations. Paths are relative to the directory handle the request is
    // sent on; '/' separates components, "." and ".." are resolved within
    // the handle's directory and may not leave it.
    /// flags, rights, path -> a = kind; reply carries the new handle.
    pub const OPEN: u8 = 1;
    /// off, len -> data (fewer bytes at end of file).
    pub const READ: u8 = 2;
    /// off, data -> bytes written.
    pub const WRITE: u8 = 3;
    /// -> a = kind, b = size, data = ino, gen (u32 each).
    pub const STAT: u8 = 4;
    /// off = cookie (0 first) -> status = name length (0 at the end),
    /// a = next cookie, b = kind, data = name.
    pub const READDIR: u8 = 5;
    /// path -> 0.
    pub const MKDIR: u8 = 6;
    /// path -> 0. Removes a file or an empty directory.
    pub const UNLINK: u8 = 7;
    /// aux = length of the first path, data = from ++ to -> 0. Replaces an
    /// existing file at `to`.
    pub const RENAME: u8 = 8;
    /// off = new size -> 0.
    pub const TRUNCATE: u8 = 9;
    /// -> data = total blocks, free blocks, total inodes, free inodes,
    /// block size (u32 each).
    pub const STATFS: u8 = 10;

    // OPEN flags.
    pub const CREATE: u8 = 1;
    pub const EXCL: u8 = 2;
    pub const TRUNC: u8 = 4;
    /// The path must name a directory.
    pub const DIRECTORY: u8 = 8;

    pub const KIND_FILE: u8 = 1;
    pub const KIND_DIR: u8 = 2;

    /// Request and reply headers.
    pub const HDR: usize = 16;
    /// Largest payload: data per READ/WRITE, or path bytes.
    pub const DATA_MAX: usize = IPC_MAX - HDR;
    /// Longest file name.
    pub const NAME_MAX: usize = 58;

    /// Request: op, flags, rights, aux, off (u64), len (u32), payload.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Req<'a> {
        pub op: u8,
        pub flags: u8,
        pub rights: u8,
        pub aux: u8,
        pub off: u64,
        pub len: u32,
        pub data: &'a [u8],
    }

    impl<'a> Req<'a> {
        pub const fn new(op: u8) -> Req<'static> {
            Req {
                op,
                flags: 0,
                rights: 0,
                aux: 0,
                off: 0,
                len: 0,
                data: &[],
            }
        }

        /// Encodes into `buf`; returns the length. The payload is cut to
        /// DATA_MAX bytes.
        pub fn encode(&self, buf: &mut [u8; IPC_MAX]) -> usize {
            buf[0] = self.op;
            buf[1] = self.flags;
            buf[2] = self.rights;
            buf[3] = self.aux;
            buf[4..12].copy_from_slice(&self.off.to_le_bytes());
            buf[12..16].copy_from_slice(&self.len.to_le_bytes());
            let n = self.data.len().min(DATA_MAX);
            buf[HDR..HDR + n].copy_from_slice(&self.data[..n]);
            HDR + n
        }

        pub fn decode(msg: &'a [u8]) -> Option<Req<'a>> {
            if msg.len() < HDR || msg.len() > IPC_MAX {
                return None;
            }
            Some(Req {
                op: msg[0],
                flags: msg[1],
                rights: msg[2],
                aux: msg[3],
                off: u64::from_le_bytes(msg[4..12].try_into().ok()?),
                len: u32::from_le_bytes(msg[12..16].try_into().ok()?),
                data: &msg[HDR..],
            })
        }
    }

    /// Reply: status (i32, an error if negative), a (u32), b (u64), payload.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Rep<'a> {
        pub status: i32,
        pub a: u32,
        pub b: u64,
        pub data: &'a [u8],
    }

    impl<'a> Rep<'a> {
        pub const fn status(status: i32) -> Rep<'static> {
            Rep {
                status,
                a: 0,
                b: 0,
                data: &[],
            }
        }

        pub fn encode(&self, buf: &mut [u8; IPC_MAX]) -> usize {
            buf[0..4].copy_from_slice(&self.status.to_le_bytes());
            buf[4..8].copy_from_slice(&self.a.to_le_bytes());
            buf[8..16].copy_from_slice(&self.b.to_le_bytes());
            let n = self.data.len().min(DATA_MAX);
            buf[HDR..HDR + n].copy_from_slice(&self.data[..n]);
            HDR + n
        }

        pub fn decode(msg: &'a [u8]) -> Option<Rep<'a>> {
            if msg.len() < HDR || msg.len() > IPC_MAX {
                return None;
            }
            Some(Rep {
                status: i32::from_le_bytes(msg[0..4].try_into().ok()?),
                a: u32::from_le_bytes(msg[4..8].try_into().ok()?),
                b: u64::from_le_bytes(msg[8..16].try_into().ok()?),
                data: &msg[HDR..],
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn handle_badges_round_trip_and_are_never_zero() {
            for (ino, gen, dir, rights) in [
                (1, 1, true, RW),
                (0x1fff_ffff, u32::MAX, false, R),
                (7, 0, false, 0),
            ] {
                let h = Handle {
                    ino,
                    gen,
                    dir,
                    rights,
                };
                assert_ne!(h.badge(), 0);
                assert_eq!(Handle::from_badge(h.badge()), Some(h));
            }
            assert_eq!(Handle::from_badge(0), None);
            assert_eq!(Handle::from_badge(1 << 32 | 7), None, "inode 0");
            assert_eq!(root(R), Handle::from_badge(root(R)).unwrap().badge());
        }

        #[test]
        fn messages_round_trip_and_reject_bad_lengths() {
            let mut buf = [0u8; IPC_MAX];
            let r = Req {
                op: WRITE,
                flags: 3,
                rights: RW,
                aux: 9,
                off: 1 << 40,
                len: 77,
                data: b"payload",
            };
            let n = r.encode(&mut buf);
            assert_eq!(n, HDR + 7);
            assert_eq!(Req::decode(&buf[..n]), Some(r));
            assert_eq!(Req::decode(&buf[..HDR - 1]), None);
            let p = Rep {
                status: -17,
                a: 2,
                b: u64::MAX,
                data: &[1, 2, 3],
            };
            let n = p.encode(&mut buf);
            assert_eq!(Rep::decode(&buf[..n]), Some(p));
            assert_eq!(Rep::decode(&[0; 3]), None);
            // Payloads longer than DATA_MAX are cut, not overflowed.
            let big = [7u8; IPC_MAX];
            let n = Req {
                data: &big,
                ..Req::new(WRITE)
            }
            .encode(&mut buf);
            assert_eq!(n, IPC_MAX);
        }
    }
}

/// Largest buffer `console_write` accepts.
pub const CONSOLE_WRITE_MAX: usize = 64 * 1024;
