//! System call dispatch. ABI: docs/abi.md and kcore::abi.
//!
//! Every handle argument is resolved through the caller's capability table
//! and checked for kind and rights before anything else happens. Authority is
//! checked when the call is made: a sender blocked in `send` delivers its
//! message even if its endpoint capability is revoked while it waits.
//!
//! User memory is never dereferenced through user virtual addresses. Buffers
//! are validated page by page against the process's page table and then
//! accessed through the kernel's identity map of the backing frames.
//! Validation happens before any effect, so a bad buffer changes nothing.

use crate::plic;
use crate::process::{Kernel, Wait};
use crate::{console, memory, timer};
use kcore::abi::{
    err, sys, CONSOLE_WRITE_MAX, IPC_MAX, RECV_MESSAGE, SEND_MOVE, USER_BASE, USER_TOP,
};
use kcore::cap::{CapError, Kind, Rights};
use kcore::sv39::{PageTable, PTE_R, PTE_U, PTE_W};
use kcore::{align_down, align_up, PAGE_SIZE};

pub enum Outcome {
    /// Write this to a0 and return to the caller.
    Return(isize),
    /// Results are already in the caller's registers.
    Resume,
    /// The caller is blocked; whoever wakes it sets its results.
    Block,
    Yield,
    Exit(i32),
}

type R<T> = Result<T, isize>;

fn cap_err(e: CapError) -> isize {
    match e {
        CapError::InvalidHandle => err::EBADH,
        CapError::Stale => err::ESTALE,
        CapError::WrongKind => err::EKIND,
        CapError::Denied | CapError::Amplify | CapError::NoGrant | CapError::AlreadyBadged => {
            err::EPERM
        }
        CapError::TableFull | CapError::OutOfNodes => err::ENOSPC,
    }
}

pub fn dispatch(k: &mut Kernel, i: usize) -> Outcome {
    let r = k.procs[i].ctx.regs;
    let (a0, a1, a2, a3, a4, n) = (r[10], r[11], r[12], r[13], r[14], r[17]);
    let result = match n {
        sys::EXIT => return Outcome::Exit(a0 as i32),
        sys::YIELD => return Outcome::Yield,
        sys::GETPID => Ok(k.procs[i].pid as isize),
        sys::CLOCK_US => Ok(timer::uptime_us() as isize),
        sys::CONSOLE_WRITE => console_write(k, i, a0, a1, a2),
        sys::CAP_INFO => cap_info(k, i, a0),
        sys::CAP_DERIVE => cap_derive(k, i, a0, a1, a2),
        sys::CAP_DELETE => cap_delete(k, i, a0),
        sys::CAP_REVOKE => {
            let t = k.procs[i].table;
            k.caps.revoke(t, a0).map(|n| n as isize).map_err(cap_err)
        }
        sys::SEND => return send(k, i, a0, a1, a2, a3, a4).unwrap_or_else(Outcome::Return),
        sys::RECV => return recv(k, i, a0, a1, a2).unwrap_or_else(Outcome::Return),
        sys::NOTIFY_SIGNAL => notify_signal(k, i, a0, a1),
        sys::NOTIFY_WAIT => return notify_wait(k, i, a0).unwrap_or_else(Outcome::Return),
        sys::NOTIFY_BIND => notify_bind(k, i, a0),
        sys::IRQ_ACK => irq_ack(k, i, a0),
        sys::MAP_DEVICE => map_device(k, i, a0, a1),
        _ => Err(err::ENOSYS),
    };
    match result {
        Ok(v) => Outcome::Return(v),
        Err(e) => Outcome::Return(e),
    }
}

fn check(k: &Kernel, i: usize, h: usize, kind: Kind, rights: Rights) -> R<kcore::cap::Cap> {
    k.caps
        .check(k.procs[i].table, h, kind, rights)
        .map_err(cap_err)
}

/// Checks every page of `[ptr, ptr + len)` is mapped with U and `need`.
/// `len` must be nonzero.
fn validate(pt: &PageTable, ptr: usize, len: usize, need: u64) -> R<()> {
    let end = ptr.checked_add(len).ok_or(err::EFAULT)?;
    if ptr < USER_BASE || end > USER_TOP {
        return Err(err::EFAULT);
    }
    for page in (align_down(ptr, PAGE_SIZE)..end).step_by(PAGE_SIZE) {
        match memory::translate_in(pt, page) {
            Some((_, pte)) if pte & (PTE_U | need) == (PTE_U | need) => {}
            _ => return Err(err::EFAULT),
        }
    }
    Ok(())
}

/// Copies between two validated user ranges through the identity map.
fn copy_user(src_pt: &PageTable, src: usize, dst_pt: &PageTable, dst: usize, n: usize) {
    let mut done = 0;
    while done < n {
        let (s, d) = (src + done, dst + done);
        let chunk = (PAGE_SIZE - s % PAGE_SIZE)
            .min(PAGE_SIZE - d % PAGE_SIZE)
            .min(n - done);
        let (spa, _) = memory::translate_in(src_pt, s).expect("validated source");
        let (dpa, _) = memory::translate_in(dst_pt, d).expect("validated destination");
        // SAFETY: both ranges lie within single user frames that were
        // validated, identity-mapped in the kernel; frames of distinct
        // mappings may coincide only for the same page, so use copy (memmove).
        unsafe { core::ptr::copy(spa as *const u8, dpa as *mut u8, chunk) };
        done += chunk;
    }
}

fn console_write(k: &Kernel, i: usize, h: usize, ptr: usize, len: usize) -> R<isize> {
    check(k, i, h, Kind::DebugLog, Rights::WRITE)?;
    if len == 0 {
        return Ok(0);
    }
    if len > CONSOLE_WRITE_MAX {
        return Err(err::EINVAL);
    }
    let pt = k.procs[i].page_table();
    validate(pt, ptr, len, PTE_R)?;
    let mut out = console::lock();
    let mut va = ptr;
    while va < ptr + len {
        let chunk = (PAGE_SIZE - va % PAGE_SIZE).min(ptr + len - va);
        let (pa, _) = memory::translate_in(pt, va).expect("validated above");
        // SAFETY: pa..pa+chunk lies in one validated user frame,
        // identity-mapped in the kernel.
        let bytes = unsafe { core::slice::from_raw_parts(pa as *const u8, chunk) };
        out.write_bytes(bytes);
        va += chunk;
    }
    Ok(len as isize)
}

fn cap_info(k: &mut Kernel, i: usize, h: usize) -> R<isize> {
    let cap = k.caps.get(k.procs[i].table, h).map_err(cap_err)?;
    let r = k.regs(i);
    r[11] = cap.rights.0 as usize;
    r[12] = cap.badge as usize;
    Ok(cap.object.kind.code() as isize)
}

fn cap_derive(k: &mut Kernel, i: usize, h: usize, rights: usize, badge: usize) -> R<isize> {
    let t = k.procs[i].table;
    let rights = Rights(u32::try_from(rights).map_err(|_| err::EPERM)?);
    let badge = (badge != 0).then_some(badge as u64);
    k.caps
        .derive(t, h, t, rights, badge)
        .map(|h| h as isize)
        .map_err(cap_err)
}

fn cap_delete(k: &mut Kernel, i: usize, h: usize) -> R<isize> {
    let t = k.procs[i].table;
    let (object, last) = k.caps.delete(t, h).map_err(cap_err)?;
    if last {
        k.destroy(object);
    }
    Ok(0)
}

/// Moves a message (and capability) from blocked-or-current sender `s` to
/// receiver `r`, whose arguments are in their saved registers and were
/// validated when they made their calls. On error nothing has changed.
fn deliver(k: &mut Kernel, s: usize, r: usize, badge: u64) -> R<()> {
    let sr = k.procs[s].ctx.regs;
    let (sbuf, slen, scap, sflags) = (sr[11], sr[12], sr[13], sr[14]);
    let rr = k.procs[r].ctx.regs;
    let (rbuf, rmax) = (rr[11], rr[12]);
    let n = slen.min(rmax);
    let (st, rt) = (k.procs[s].table, k.procs[r].table);
    let handle = if scap == 0 {
        0
    } else if sflags & SEND_MOVE != 0 {
        k.caps.move_to(st, scap, rt).map_err(cap_err)?
    } else {
        let c = k.caps.get(st, scap).map_err(cap_err)?;
        k.caps
            .derive(st, scap, rt, c.rights, None)
            .map_err(cap_err)?
    };
    if n > 0 {
        copy_user(
            k.procs[s].page_table(),
            sbuf,
            k.procs[r].page_table(),
            rbuf,
            n,
        );
    }
    let rr = k.regs(r);
    rr[10] = n;
    rr[11] = badge as usize;
    rr[12] = handle;
    rr[13] = RECV_MESSAGE;
    k.regs(s)[10] = 0;
    Ok(())
}

fn send(
    k: &mut Kernel,
    i: usize,
    h: usize,
    buf: usize,
    len: usize,
    cap: usize,
    flags: usize,
) -> R<Outcome> {
    if flags & !SEND_MOVE != 0 || len > IPC_MAX {
        return Err(err::EINVAL);
    }
    let ep = check(k, i, h, Kind::Endpoint, Rights::SEND)?;
    if len > 0 {
        validate(k.procs[i].page_table(), buf, len, PTE_R)?;
    }
    if cap != 0 {
        let c = k.caps.get(k.procs[i].table, cap).map_err(cap_err)?;
        if flags & SEND_MOVE == 0 && !c.rights.contains(Rights::GRANT) {
            return Err(err::EPERM);
        }
    }
    let id = ep.object.id;
    match k.objects.endpoint(id).receivers.pop_front() {
        Some(r) => match deliver(k, i, r, ep.badge) {
            Ok(()) => {
                k.wake(r);
                Ok(Outcome::Resume)
            }
            Err(e) => {
                k.objects.endpoint(id).receivers.push_front(r);
                Err(e)
            }
        },
        None => {
            k.objects.endpoint(id).senders.push_back(i);
            k.block(
                i,
                Wait::Send {
                    ep: id,
                    badge: ep.badge,
                },
            );
            Ok(Outcome::Block)
        }
    }
}

fn recv(k: &mut Kernel, i: usize, h: usize, buf: usize, max: usize) -> R<Outcome> {
    let ep = check(k, i, h, Kind::Endpoint, Rights::RECV)?;
    let max = max.min(IPC_MAX);
    if max > 0 {
        validate(k.procs[i].page_table(), buf, max, PTE_R | PTE_W)?;
    }
    k.regs(i)[12] = max;
    if let Some(nid) = k.procs[i].bound {
        let n = k.objects.notification(nid);
        if n.bits != 0 {
            let bits = core::mem::take(&mut n.bits);
            let r = k.regs(i);
            r[10] = 0;
            r[11] = bits as usize;
            r[12] = 0;
            r[13] = kcore::abi::RECV_NOTIFICATION;
            return Ok(Outcome::Resume);
        }
    }
    let id = ep.object.id;
    while let Some(s) = k.objects.endpoint(id).senders.pop_front() {
        let Wait::Send { badge, .. } = k.procs[s].wait else {
            unreachable!("queued sender not waiting to send")
        };
        k.procs[s].wait = Wait::None;
        match deliver(k, s, i, badge) {
            Ok(()) => {
                k.wake(s);
                return Ok(Outcome::Resume);
            }
            // The sender's capability went away or this table is full: the
            // send fails, the receiver tries the next sender.
            Err(e) => {
                k.regs(s)[10] = e as usize;
                k.procs[s].wait = Wait::Send { ep: id, badge };
                k.wake(s);
            }
        }
    }
    k.objects.endpoint(id).receivers.push_back(i);
    k.block(i, Wait::Recv { ep: id });
    Ok(Outcome::Block)
}

fn notify_signal(k: &mut Kernel, i: usize, h: usize, bits: usize) -> R<isize> {
    let c = check(k, i, h, Kind::Notification, Rights::SEND)?;
    // Bit 63 is reserved so that notify_wait results are never negative.
    if bits >> 63 != 0 {
        return Err(err::EINVAL);
    }
    k.signal(c.object.id, bits as u64);
    Ok(0)
}

fn notify_wait(k: &mut Kernel, i: usize, h: usize) -> R<Outcome> {
    let c = check(k, i, h, Kind::Notification, Rights::RECV)?;
    let n = k.objects.notification(c.object.id);
    if n.bits != 0 {
        let bits = core::mem::take(&mut n.bits);
        k.regs(i)[10] = bits as usize;
        return Ok(Outcome::Resume);
    }
    if n.waiter.is_some() {
        return Err(err::EBUSY);
    }
    n.waiter = Some(i);
    k.block(i, Wait::Notify { n: c.object.id });
    Ok(Outcome::Block)
}

fn notify_bind(k: &mut Kernel, i: usize, h: usize) -> R<isize> {
    let c = check(k, i, h, Kind::Notification, Rights::RECV)?;
    let n = k.objects.notification(c.object.id);
    if n.bound.is_some() || k.procs[i].bound.is_some() {
        return Err(err::EBUSY);
    }
    k.objects.notification(c.object.id).bound = Some(i);
    k.procs[i].bound = Some(c.object.id);
    Ok(0)
}

fn irq_ack(k: &mut Kernel, i: usize, h: usize) -> R<isize> {
    let c = check(k, i, h, Kind::Irq, Rights::WRITE)?;
    let line = &mut k.objects.irqs[c.object.id as usize];
    if !line.claimed {
        return Err(err::EINVAL);
    }
    line.claimed = false;
    plic::complete(line.irq);
    Ok(0)
}

fn map_device(k: &mut Kernel, i: usize, h: usize, va: usize) -> R<isize> {
    let c = check(
        k,
        i,
        h,
        Kind::DeviceMemory,
        Rights::READ.union(Rights::WRITE),
    )?;
    let region = k.objects.devices[c.object.id as usize];
    let pa = align_down(region.base as usize, PAGE_SIZE);
    let size = align_up(region.end() as usize, PAGE_SIZE) - pa;
    let end = va.checked_add(size).ok_or(err::EINVAL)?;
    if !va.is_multiple_of(PAGE_SIZE) || va < USER_BASE || end > USER_TOP {
        return Err(err::EINVAL);
    }
    let pt = k.procs[i]
        .pt
        .as_mut()
        .expect("live process has a page table");
    if (va..end)
        .step_by(PAGE_SIZE)
        .any(|p| memory::translate_in(pt, p).is_some())
    {
        return Err(err::EBUSY);
    }
    for off in (0..size).step_by(PAGE_SIZE) {
        if memory::map_user(pt, va + off, pa + off, PTE_U | PTE_R | PTE_W).is_err() {
            // Out of page-table memory: leave nothing half-mapped.
            for done in (0..off).step_by(PAGE_SIZE) {
                memory::unmap_user(pt, va + done).expect("mapped by this call");
            }
            return Err(err::ENOSPC);
        }
    }
    Ok(0)
}
