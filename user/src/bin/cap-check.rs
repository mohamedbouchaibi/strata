//! Exercises capabilities from user space: handle validation, kind and
//! rights checks, derivation, IPC argument checks, notifications, copy,
//! move and revocation across processes, and call/reply, with cap-peer at
//! the other end of the endpoint.
#![no_std]
#![no_main]

use core::fmt::Debug;
use ulib::abi::{
    err, initial_handle, kind, rights, sys as nr, IPC_MAX, RECV_MESSAGE, RECV_NOTIFICATION,
    SEND_MOVE, STDOUT,
};
use ulib::println;
use ulib::sys::{self, CapInfo, Msg};

ulib::entry!(main);

const EP: usize = initial_handle(1);
const NOTE: usize = initial_handle(2);
const SR: usize = rights::SEND | rights::RECV;
const SRG: usize = SR | rights::GRANT;
const SG: usize = rights::SEND | rights::GRANT;
/// Badge of cap-peer's endpoint capability, set by the kernel.
const PEER_BADGE: u64 = 77;
const KERNEL_ADDR: usize = 0x8020_0000;

struct Checks {
    run: usize,
    failed: usize,
}

impl Checks {
    fn eq<T: PartialEq + Debug>(&mut self, what: &str, got: T, want: T) {
        self.run += 1;
        if got != want {
            self.failed += 1;
            println!("cap-check: FAIL {}: got {:?}, want {:?}", what, got, want);
        }
    }

    /// Receives cap-peer's one-byte verdict on the last command.
    fn peer_says(&mut self, what: &str) {
        let mut buf = [0u8; 8];
        let got = sys::recv(EP, &mut buf).map(|m| (m.kind, m.badge, m.cap, m.len, buf[0]));
        self.eq(what, got, Ok((RECV_MESSAGE, PEER_BADGE, 0, 1, 1)));
    }
}

fn info(kind: usize, rights: usize, badge: u64) -> Result<CapInfo, isize> {
    Ok(CapInfo {
        kind,
        rights,
        badge,
    })
}

fn main() -> i32 {
    let mut t = Checks { run: 0, failed: 0 };
    let me = sys::getpid() as u64;
    let mut buf = [0u8; 16];

    // Initial capabilities, as the kernel set them up.
    t.eq(
        "stdout",
        sys::cap_info(STDOUT),
        info(kind::ENDPOINT, rights::SEND, me),
    );
    t.eq("endpoint", sys::cap_info(EP), info(kind::ENDPOINT, SRG, 0));
    t.eq(
        "notification",
        sys::cap_info(NOTE),
        info(kind::NOTIFICATION, SR, 0),
    );

    // Malformed handles and stale handles are told apart.
    t.eq("handle 0", sys::cap_info(0), Err(err::EBADH));
    t.eq(
        "slot out of range",
        sys::cap_info(initial_handle(0xffff)),
        Err(err::EBADH),
    );
    t.eq(
        "bits above 48",
        sys::cap_info(1 << 50 | STDOUT),
        Err(err::EBADH),
    );
    t.eq(
        "empty slot",
        sys::cap_info(initial_handle(40)),
        Err(err::ESTALE),
    );
    t.eq(
        "wrong generation",
        sys::cap_info(STDOUT + (1 << 16)),
        Err(err::ESTALE),
    );

    // Kind and rights.
    t.eq("signal an endpoint", sys::notify_signal(EP, 1), err::EKIND);
    t.eq(
        "send to a notification",
        sys::send(NOTE, b"x", 0, 0),
        err::EKIND,
    );
    t.eq("irq_ack with an endpoint", sys::irq_ack(EP), err::EKIND);
    t.eq(
        "map_device with a notification",
        sys::map_device(NOTE, 0x30_0000_0000),
        Err(err::EKIND),
    );
    t.eq(
        "console_write with an endpoint",
        sys::console_write(STDOUT, b"x"),
        err::EKIND,
    );
    t.eq(
        "recv on send-only",
        sys::recv(STDOUT, &mut buf),
        Err(err::EPERM),
    );

    // Derivation: rights only shrink, GRANT is needed, a badge is fixed once set.
    t.eq(
        "derive without grant",
        sys::cap_derive(STDOUT, rights::SEND, 0),
        Err(err::EPERM),
    );
    t.eq(
        "unknown rights bit",
        sys::cap_derive(EP, 1 << 7, 0),
        Err(err::EPERM),
    );
    let sg = sys::cap_derive(EP, SG, 5).unwrap_or(0);
    t.eq("derived", sys::cap_info(sg), info(kind::ENDPOINT, SG, 5));
    t.eq("amplify", sys::cap_derive(sg, SR, 0), Err(err::EPERM));
    t.eq(
        "rebadge",
        sys::cap_derive(sg, rights::SEND, 6),
        Err(err::EPERM),
    );
    let same = sys::cap_derive(sg, rights::SEND, 5);
    t.eq("restate badge, delete", same.map(sys::cap_delete), Ok(0));
    let ro = sys::cap_derive(EP, rights::RECV, 0).unwrap_or(0);
    t.eq("send on recv-only", sys::send(ro, b"x", 0, 0), err::EPERM);
    t.eq("delete", sys::cap_delete(ro), 0);
    t.eq("deleted handle", sys::cap_info(ro), Err(err::ESTALE));
    t.eq("delete twice", sys::cap_delete(ro), err::ESTALE);
    t.eq("revoke without children", sys::cap_revoke(STDOUT), 0);

    // IPC argument checks fail before anything is queued or delivered.
    t.eq(
        "oversized message",
        sys::send(EP, &[0; IPC_MAX + 1], 0, 0),
        err::EINVAL,
    );
    t.eq("unknown send flag", sys::send(EP, b"x", 0, 2), err::EINVAL);
    let raw = |n, a: [usize; 5]| sys::syscall5(n, a)[0] as isize;
    t.eq(
        "kernel send buffer",
        raw(nr::SEND, [EP, KERNEL_ADDR, 4, 0, 0]),
        err::EFAULT,
    );
    t.eq(
        "kernel recv buffer",
        raw(nr::RECV, [EP, KERNEL_ADDR, 4, 0, 0]),
        err::EFAULT,
    );
    t.eq(
        "copy without grant",
        sys::send(EP, b"x", STDOUT, 0),
        err::EPERM,
    );
    t.eq(
        "send a stale capability",
        sys::send(EP, b"x", ro, 0),
        err::ESTALE,
    );

    // Notifications.
    t.eq("signal", sys::notify_signal(NOTE, 0b101), 0);
    t.eq("wait", sys::notify_wait(NOTE), Ok(0b101));
    sys::notify_signal(NOTE, 0b10);
    sys::notify_signal(NOTE, 0b1000);
    t.eq("bits accumulate", sys::notify_wait(NOTE), Ok(0b1010));
    t.eq(
        "reserved bit 63",
        sys::notify_signal(NOTE, 1 << 63),
        err::EINVAL,
    );
    t.eq("bind", sys::notify_bind(NOTE), 0);
    t.eq("bind twice", sys::notify_bind(NOTE), err::EBUSY);
    t.eq("signal bound", sys::notify_signal(NOTE, 4), 0);
    let note = Msg {
        len: 0,
        badge: 4,
        cap: 0,
        kind: RECV_NOTIFICATION,
        reply: 0,
    };
    t.eq(
        "recv returns the notification",
        sys::recv(EP, &mut buf),
        Ok(note),
    );

    // Copy: sg has GRANT, so cap-peer gets a copy (a child of sg).
    t.eq("send with copy", sys::send(EP, b"copy", sg, 0), 0);
    t.eq("copy keeps the original", sys::cap_info(sg).is_ok(), true);
    t.peer_says("peer got the copy");

    // Move: a capability without GRANT can be moved but not copied.
    let mv = sys::cap_derive(EP, rights::SEND, 9).unwrap_or(0);
    t.eq(
        "copy without grant",
        sys::send(EP, b"move", mv, 0),
        err::EPERM,
    );
    t.eq("send with move", sys::send(EP, b"move", mv, SEND_MOVE), 0);
    t.eq("moved handle", sys::cap_info(mv), Err(err::ESTALE));
    t.peer_says("peer got the moved capability");

    // Revoke: deletes cap-peer's copy, keeps the original.
    t.eq("revoke", sys::cap_revoke(sg), 1);
    t.eq(
        "revoker keeps its capability",
        sys::cap_info(sg).is_ok(),
        true,
    );
    t.eq("ask peer", sys::send(EP, b"stale?", 0, 0), 0);
    t.peer_says("peer's copy is gone");

    // Call and reply.
    let mut cb = [0u8; 16];
    cb[..4].copy_from_slice(b"echo");
    let r = sys::call(EP, &mut cb, 4, 0, 0).map(|m| (m.len, m.cap, m.kind));
    t.eq("call", r, Ok((5, 0, RECV_MESSAGE)));
    t.eq("answer", &cb[..5], b"echo!");
    t.peer_says("peer's reply capability is used up");
    let mut short = [b'c'; 2];
    let r = sys::call(EP, &mut short, 1, 0, 0).map(|m| m.len);
    t.eq("answer cut to the caller's buffer", r, Ok(2));
    t.eq("cut answer", &short, b"ec");
    t.peer_says("peer answered the short call");
    cb[..6].copy_from_slice(b"misuse");
    let r = sys::call(EP, &mut cb, 6, 0, 0).map(|m| m.len);
    t.eq("reply capability rules", (r, &cb[..2]), (Ok(2), &b"ok"[..]));
    t.peer_says("peer checked its reply capability");
    cb[..4].copy_from_slice(b"drop");
    t.eq(
        "reply capability deleted unanswered",
        sys::call(EP, &mut cb, 4, 0, 0).map(|m| m.len),
        Err(err::EPIPE),
    );
    t.peer_says("peer dropped the reply capability");
    t.eq(
        "call with a notification",
        sys::call(NOTE, &mut cb, 1, 0, 0).map(|m| m.len),
        Err(err::EKIND),
    );
    t.eq(
        "call with a kernel reply buffer",
        sys::syscall6(nr::CALL, [EP, KERNEL_ADDR, 0, 0, 0, 8])[0] as isize,
        err::EFAULT,
    );
    // The peer exits holding a reply capability: the caller is told.
    cb[..4].copy_from_slice(b"exit");
    t.eq(
        "callee exits without answering",
        sys::call(EP, &mut cb, 4, 0, 0).map(|m| m.len),
        Err(err::EPIPE),
    );
    // With no capability left that can receive on the endpoint, send and
    // call fail at once instead of blocking forever.
    let s = sys::cap_derive(EP, rights::SEND, 0).unwrap_or(0);
    t.eq(
        "delete the last receiving capability",
        sys::cap_delete(EP),
        0,
    );
    t.eq(
        "send with no receiver",
        sys::send(s, b"x", 0, 0),
        err::EPIPE,
    );
    t.eq(
        "call with no receiver",
        sys::call(s, &mut cb, 1, 0, 0).map(|m| m.len),
        Err(err::EPIPE),
    );

    if t.failed == 0 {
        println!("cap-check: ok ({} checks)", t.run);
        0
    } else {
        println!("cap-check: {} of {} checks failed", t.failed, t.run);
        1
    }
}
