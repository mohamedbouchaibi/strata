//! Processes and the scheduler.
//!
//! One thread per process. Each process has its own Sv39 root table, which
//! shares the kernel's root slots 0..128 and owns user slots 128..256, and a
//! 64 KiB kernel stack slot with a guard page.
//!
//! Scheduling follows xv6: a scheduler loop runs on the boot stack and
//! switches to a process's kernel thread; the thread switches back when it
//! yields, is preempted by the timer, exits or is killed. The kernel runs with
//! supervisor interrupts disabled, so preemption happens only in user mode.
//! The scheduler lock is never held across a context switch.
//!
//! The same lock guards the capability tables and kernel objects, so a
//! system call sees a consistent view of processes, capabilities and IPC
//! queues. A process blocked in IPC is not runnable; whoever wakes it writes
//! its results into its saved registers first.

use crate::memory;
use crate::object::{Device, Objects};
use crate::sync::IrqSpinLock;
use crate::syscall::{self, Outcome};
use crate::{console, plic, println, timer, trap, virtio};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::arch::asm;
use kcore::abi::{err, RECV_NOTIFICATION};
use kcore::abi::{USER_BASE, USER_STACK_SIZE, USER_STACK_TOP, USER_TOP};
use kcore::cap::{Cap, CapError, CapSpace, Kind, Object, Rights};
use kcore::elf::{self, ElfError, PF_R, PF_W, PF_X};
use kcore::sv39::{PageTable, PTE_R, PTE_U, PTE_W, PTE_X};
use kcore::PAGE_SIZE;

/// Saved user registers. Layout is fixed by trap.s.
#[repr(C)]
pub struct UserContext {
    pub regs: [usize; 32],
    pub sstatus: usize,
    pub sepc: usize,
    pub kernel_sp: usize,
}

const _: () = assert!(core::mem::offset_of!(UserContext, sstatus) == 256);
const _: () = assert!(core::mem::offset_of!(UserContext, kernel_sp) == 272);

/// Callee-saved registers for kernel-to-kernel switches. Layout fixed by trap.s.
#[repr(C)]
struct SwitchContext {
    ra: usize,
    sp: usize,
    s: [usize; 12],
}

impl SwitchContext {
    const fn zeroed() -> Self {
        SwitchContext {
            ra: 0,
            sp: 0,
            s: [0; 12],
        }
    }
}

extern "C" {
    fn __switch(save: *mut SwitchContext, load: *const SwitchContext);
    fn __return_to_user(ctx: *const UserContext) -> !;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Runnable,
    Blocked,
    Exited(i32),
    Killed,
}

/// What a blocked process is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    None,
    /// In `send` on an endpoint; the badge of the capability it sent with.
    Send {
        ep: u32,
        badge: u64,
    },
    /// In `call`, message not yet taken.
    Call {
        ep: u32,
        badge: u64,
    },
    /// In `call`, message taken; waiting for an answer through reply object
    /// `reply`.
    Reply {
        reply: u32,
    },
    Recv {
        ep: u32,
    },
    Notify {
        n: u32,
    },
}

pub struct Process {
    pub pid: usize,
    pub name: &'static str,
    pub state: State,
    /// Daemons are stopped by the kernel once every other process has ended.
    pub daemon: bool,
    /// Index of this process's capability table.
    pub table: usize,
    pub wait: Wait,
    /// Notification bound with notify_bind.
    pub bound: Option<u32>,
    pub ctx: UserContext,
    switch: SwitchContext,
    pub pt: Option<PageTable>,
    kstack: usize,
}

impl Process {
    pub fn page_table(&self) -> &PageTable {
        self.pt.as_ref().expect("live process has a page table")
    }
}

pub const CAP_TABLES: usize = 16;
pub const CAP_SLOTS: usize = 64;
pub const CAP_NODES: usize = 512;

pub struct Kernel {
    // Boxed so a process's saved contexts keep their address when the Vec
    // grows: trap.s and __switch hold raw pointers to them.
    #[allow(clippy::vec_box)]
    pub procs: Vec<Box<Process>>,
    current: Option<usize>,
    last: Option<usize>,
    sched_ctx: SwitchContext,
    next_pid: usize,
    preemptions: u64,
    pub caps: CapSpace<CAP_TABLES, CAP_SLOTS, CAP_NODES>,
    table_used: [bool; CAP_TABLES],
    pub objects: Objects,
}

static SCHED: IrqSpinLock<Kernel> = IrqSpinLock::new(Kernel {
    procs: Vec::new(),
    current: None,
    last: None,
    sched_ctx: SwitchContext::zeroed(),
    next_pid: 1,
    preemptions: 0,
    caps: CapSpace::new(),
    table_used: [false; CAP_TABLES],
    objects: Objects::new(),
});

/// Runs `f` with the kernel state locked.
pub fn with_kernel<R>(f: impl FnOnce(&mut Kernel) -> R) -> R {
    f(&mut SCHED.lock())
}

impl Kernel {
    fn index_of(&self, pid: usize) -> usize {
        self.procs
            .iter()
            .position(|p| p.pid == pid)
            .expect("no such pid")
    }

    /// Puts an original capability into `pid`'s table.
    pub fn grant(&mut self, pid: usize, cap: Cap) -> Result<usize, CapError> {
        let t = self.procs[self.index_of(pid)].table;
        self.caps.insert_root(t, cap)
    }

    /// Derives a capability from one of `from`'s into `to`'s table.
    pub fn grant_derived(
        &mut self,
        from: usize,
        h: usize,
        to: usize,
        rights: Rights,
        badge: Option<u64>,
    ) -> Result<usize, CapError> {
        let (ft, tt) = (
            self.procs[self.index_of(from)].table,
            self.procs[self.index_of(to)].table,
        );
        self.caps.derive(ft, h, tt, rights, badge)
    }

    pub fn regs(&mut self, i: usize) -> &mut [usize; 32] {
        &mut self.procs[i].ctx.regs
    }

    pub fn block(&mut self, i: usize, wait: Wait) {
        self.procs[i].state = State::Blocked;
        self.procs[i].wait = wait;
    }

    pub fn wake(&mut self, i: usize) {
        debug_assert_eq!(self.procs[i].state, State::Blocked);
        self.procs[i].state = State::Runnable;
        self.procs[i].wait = Wait::None;
    }

    /// Wakes a blocked process with an error result.
    fn fail(&mut self, i: usize, e: isize) {
        self.regs(i)[10] = e as usize;
        self.wake(i);
    }

    /// ORs `bits` into a notification and delivers it to a waiter or a bound
    /// process blocked in recv, if there is one.
    pub fn signal(&mut self, nid: u32, bits: u64) {
        let n = self.objects.notification(nid);
        n.bits |= bits;
        if n.bits == 0 {
            return;
        }
        if let Some(w) = n.waiter.take() {
            let b = core::mem::take(&mut n.bits);
            self.regs(w)[10] = b as usize;
            self.wake(w);
            return;
        }
        let Some(b) = n.bound else { return };
        if let Wait::Recv { ep } = self.procs[b].wait {
            let bits = core::mem::take(&mut self.objects.notification(nid).bits);
            self.objects.endpoint(ep).receivers.retain(|&r| r != b);
            let r = self.regs(b);
            r[10] = 0;
            r[11] = bits as usize;
            r[12] = 0;
            r[13] = RECV_NOTIFICATION;
            r[14] = 0;
            self.wake(b);
        }
    }

    /// Removes a process from whatever queue it is blocked on.
    fn unqueue(&mut self, i: usize) {
        match self.procs[i].wait {
            Wait::None => {}
            Wait::Send { ep, .. } | Wait::Call { ep, .. } => {
                self.objects.endpoint(ep).senders.retain(|&x| x != i)
            }
            Wait::Reply { reply } => self.objects.reply(reply).caller = None,
            Wait::Recv { ep } => self.objects.endpoint(ep).receivers.retain(|&x| x != i),
            Wait::Notify { n } => self.objects.notification(n).waiter = None,
        }
        self.procs[i].wait = Wait::None;
    }

    /// Wakes, with EPIPE, every process waiting to send on endpoint `o` once
    /// no capability that could receive on it is left. Called whenever
    /// capabilities to an endpoint may have been removed.
    pub fn check_receivers(&mut self, o: Object) {
        if o.kind != Kind::Endpoint {
            return;
        }
        let Some(Some(ep)) = self.objects.endpoints.get(o.id as usize) else {
            return;
        };
        if ep.senders.is_empty() || self.caps.holds(o, Rights::RECV) {
            return;
        }
        let senders = core::mem::take(&mut self.objects.endpoint(o.id).senders);
        for s in senders {
            self.procs[s].wait = Wait::None;
            self.fail(s, err::EPIPE);
        }
    }

    /// Destroys an object whose last capability is gone. Processes still
    /// blocked on an endpoint or notification are woken with ESTALE; a
    /// caller still waiting on a reply object with EPIPE.
    pub fn destroy(&mut self, o: Object) {
        match o.kind {
            Kind::Endpoint => {
                let ep = self.objects.endpoints[o.id as usize]
                    .take()
                    .expect("endpoint destroyed twice");
                for i in ep.senders.into_iter().chain(ep.receivers) {
                    self.procs[i].wait = Wait::None;
                    self.fail(i, err::ESTALE);
                }
            }
            Kind::Notification => {
                let n = self.objects.notifications[o.id as usize]
                    .take()
                    .expect("notification destroyed twice");
                if let Some(w) = n.waiter {
                    self.procs[w].wait = Wait::None;
                    self.fail(w, err::ESTALE);
                }
                if let Some(b) = n.bound {
                    self.procs[b].bound = None;
                }
            }
            Kind::DeviceMemory => {
                let d = self.objects.devices[o.id as usize]
                    .take()
                    .expect("device memory destroyed twice");
                if let Device::Dma { region, device } = d {
                    virtio::reset(device);
                    memory::free_dma(region);
                }
            }
            Kind::Reply => {
                let r = self.objects.replies[o.id as usize]
                    .take()
                    .expect("reply object destroyed twice");
                if let Some(c) = r.caller {
                    debug_assert_eq!(self.procs[c].wait, Wait::Reply { reply: o.id });
                    self.procs[c].wait = Wait::None;
                    self.fail(c, err::EPIPE);
                }
            }
            // Interrupt lines and the debug log are fixed.
            Kind::Irq | Kind::DebugLog => {}
        }
    }

    /// Handles all pending PLIC interrupts: each is signalled to the
    /// notification its line is attached to and stays claimed (masked) until
    /// the driver calls irq_ack.
    fn external_interrupt(&mut self) {
        loop {
            let irq = plic::claim();
            if irq == 0 {
                break;
            }
            match self.objects.irqs.iter_mut().find(|l| l.irq == irq) {
                Some(line) => {
                    line.claimed = true;
                    let (n, bit) = (line.notification, line.bit);
                    self.signal(n, bit);
                }
                None => {
                    println!("irq: spurious interrupt {irq}");
                    plic::complete(irq);
                }
            }
        }
    }
}

/// Entry point for supervisor external interrupts (from user mode or idle).
pub fn external_interrupt() {
    SCHED.lock().external_interrupt();
}

#[derive(Debug)]
#[allow(dead_code)] // fields are read through Debug in boot diagnostics
pub enum SpawnError {
    Elf(ElfError),
    OutOfMemory,
    NoCapTable,
}

const SSTATUS_SIE: usize = 1 << 1;
const SSTATUS_SPIE: usize = 1 << 5;
const SSTATUS_SPP: usize = 1 << 8;
const SSTATUS_FS: usize = 3 << 13;
const SSTATUS_SUM: usize = 1 << 18;

/// sstatus for entering user mode: previous privilege U, interrupts enabled
/// after sret, no kernel access to user memory (SUM = 0), FPU off (user
/// programs are soft-float; FP instructions trap as illegal).
fn user_sstatus() -> usize {
    let s: usize;
    // SAFETY: reading sstatus has no side effects.
    unsafe { asm!("csrr {}, sstatus", out(reg) s) };
    (s & !(SSTATUS_SPP | SSTATUS_SIE | SSTATUS_SUM | SSTATUS_FS)) | SSTATUS_SPIE
}

fn load_image(pt: &mut PageTable, file: &[u8], image: &elf::Image) -> Result<(), SpawnError> {
    for seg in image.segments() {
        let mut flags = PTE_U;
        if seg.flags & PF_R != 0 {
            flags |= PTE_R;
        }
        if seg.flags & PF_W != 0 {
            flags |= PTE_W | PTE_R;
        }
        if seg.flags & PF_X != 0 {
            flags |= PTE_X;
        }
        for page in seg.page_range().step_by(PAGE_SIZE) {
            let frame = memory::alloc_zeroed_frame().ok_or(SpawnError::OutOfMemory)?;
            let lo = page.max(seg.vaddr);
            let hi = (page + PAGE_SIZE).min(seg.vaddr + seg.filesz);
            if lo < hi {
                let src = &file[seg.offset + (lo - seg.vaddr)..seg.offset + (hi - seg.vaddr)];
                // SAFETY: frame is a fresh, identity-mapped page we own;
                // lo - page + src.len() <= PAGE_SIZE.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        src.as_ptr(),
                        (frame + (lo - page)) as *mut u8,
                        src.len(),
                    )
                };
            }
            memory::map_user(pt, page, frame, flags).map_err(|_| {
                memory::free_frame(frame);
                SpawnError::OutOfMemory
            })?;
        }
    }
    for page in (USER_STACK_TOP - USER_STACK_SIZE..USER_STACK_TOP).step_by(PAGE_SIZE) {
        let frame = memory::alloc_zeroed_frame().ok_or(SpawnError::OutOfMemory)?;
        memory::map_user(pt, page, frame, PTE_U | PTE_R | PTE_W).map_err(|_| {
            memory::free_frame(frame);
            SpawnError::OutOfMemory
        })?;
    }
    Ok(())
}

/// Creates a process from an ELF image. It runs when the scheduler next
/// runs, with `arg` in a0.
pub fn spawn(
    name: &'static str,
    file: &[u8],
    daemon: bool,
    arg: usize,
) -> Result<usize, SpawnError> {
    let image = elf::parse(file, USER_BASE..USER_TOP).map_err(SpawnError::Elf)?;
    let mut pt = memory::new_user_page_table().ok_or(SpawnError::OutOfMemory)?;
    if let Err(e) = load_image(&mut pt, file, &image) {
        memory::destroy_user_page_table(pt);
        return Err(e);
    }
    let Some(kstack) = memory::alloc_kernel_stack() else {
        memory::destroy_user_page_table(pt);
        return Err(SpawnError::OutOfMemory);
    };
    let kstack_top = kstack + memory::KERNEL_STACK_SLOT;

    let mut s = SCHED.lock();
    let Some(table) = s.table_used.iter().position(|u| !u) else {
        drop(s);
        memory::free_kernel_stack(kstack);
        memory::destroy_user_page_table(pt);
        return Err(SpawnError::NoCapTable);
    };
    assert!(s.caps.reset_table(table), "free capability table not empty");
    s.table_used[table] = true;
    let pid = s.next_pid;
    s.next_pid += 1;
    let mut p = Box::new(Process {
        pid,
        name,
        state: State::Runnable,
        daemon,
        table,
        wait: Wait::None,
        bound: None,
        ctx: UserContext {
            regs: [0; 32],
            sstatus: user_sstatus(),
            sepc: image.entry,
            kernel_sp: kstack_top,
        },
        switch: SwitchContext::zeroed(),
        pt: Some(pt),
        kstack,
    });
    p.ctx.regs[2] = USER_STACK_TOP;
    p.ctx.regs[10] = arg;
    p.switch.ra = thread_start as *const () as usize;
    p.switch.sp = kstack_top;
    s.procs.push(p);
    Ok(pid)
}

fn current() -> *mut Process {
    let mut s = SCHED.lock();
    let i = s.current.expect("no current process");
    &mut *s.procs[i] as *mut Process
}

/// First code a new process's kernel thread runs.
extern "C" fn thread_start() -> ! {
    let p = current();
    // SAFETY: p is the current process; its context was initialised by spawn.
    unsafe { __return_to_user(&(*p).ctx) }
}

fn switch_to_scheduler(p: *mut Process) {
    // The guard must be dropped before switching: `&mut SCHED.lock().field`
    // in a `let` would extend the guard's lifetime to the whole function and
    // deadlock the scheduler.
    let sched = {
        let mut s = SCHED.lock();
        &mut s.sched_ctx as *mut SwitchContext
    };
    // SAFETY: p and sched live in the static scheduler; interrupts are off and
    // there is one hart, so nothing else touches them during the switch.
    unsafe { __switch(&mut (*p).switch, sched) };
}

fn finish(p: *mut Process, state: State) -> ! {
    // SAFETY: p is the current process.
    unsafe { (*p).state = state };
    switch_to_scheduler(p);
    unreachable!("finished process was resumed");
}

#[no_mangle]
extern "C" fn user_trap(ctx: *mut UserContext) -> ! {
    let p = current();
    let (scause, stval): (usize, usize);
    // SAFETY: reading trap CSRs has no side effects.
    unsafe {
        asm!("csrr {}, scause", out(reg) scause);
        asm!("csrr {}, stval", out(reg) stval);
    }
    let code = scause & !(1 << 63);
    // ctx points into the current process (trap.s saved it there). It is only
    // touched through short raw-pointer accesses, because system calls reach
    // the same context through the kernel lock.
    if scause >> 63 != 0 {
        match code {
            5 => {
                timer::on_interrupt();
                SCHED.lock().preemptions += 1;
                switch_to_scheduler(p);
            }
            9 => external_interrupt(),
            _ => panic!("unexpected interrupt {code} from user mode"),
        }
    } else if code == 8 {
        // SAFETY: see above.
        unsafe { (*ctx).sepc += 4 };
        let outcome = {
            let mut k = SCHED.lock();
            let i = k.current.expect("syscall without current process");
            syscall::dispatch(&mut k, i)
        };
        match outcome {
            // SAFETY: see above; the lock is released.
            Outcome::Return(v) => unsafe { (*ctx).regs[10] = v as usize },
            Outcome::Resume => {}
            // dispatch marked the process blocked; the waker sets results.
            Outcome::Block => switch_to_scheduler(p),
            Outcome::Yield => {
                // SAFETY: as above.
                unsafe { (*ctx).regs[10] = 0 };
                switch_to_scheduler(p);
            }
            Outcome::Exit(code) => {
                // SAFETY: p is the current process.
                let pr = unsafe { &*p };
                println!(
                    "proc: pid {} ({}) exited with code {}",
                    pr.pid, pr.name, code
                );
                finish(p, State::Exited(code));
            }
        }
    } else {
        // SAFETY: as above.
        let (pr, sepc) = unsafe { (&*p, (*ctx).sepc) };
        println!(
            "proc: pid {} ({}) killed: {} at sepc={:#x} stval={:#x}",
            pr.pid,
            pr.name,
            trap::exception_name(code),
            sepc,
            stval
        );
        finish(p, State::Killed);
    }
    // SAFETY: ctx is this process's saved state; interrupts are off.
    unsafe { __return_to_user(ctx) }
}

fn reap(k: &mut Kernel, i: usize) {
    k.unqueue(i);
    if let Some(n) = k.procs[i].bound.take() {
        k.objects.notification(n).bound = None;
    }
    let table = k.procs[i].table;
    // Endpoints this process could receive on: without its capabilities,
    // processes waiting to send there may have no receiver left.
    let receiving: Vec<Object> = k
        .caps
        .entries(table)
        .filter(|(_, c)| c.object.kind == Kind::Endpoint && c.rights.contains(Rights::RECV))
        .map(|(_, c)| c.object)
        .collect();
    let mut dead = Vec::new();
    k.caps.clear_table(table, |o| dead.push(o));
    for o in dead {
        k.destroy(o);
    }
    for o in receiving {
        k.check_receivers(o);
    }
    k.table_used[table] = false;
    let p = &mut k.procs[i];
    if let Some(pt) = p.pt.take() {
        memory::destroy_user_page_table(pt);
    }
    if p.kstack != 0 {
        memory::free_kernel_stack(p.kstack);
        p.kstack = 0;
    }
}

enum Next {
    Run(*mut SwitchContext, *const SwitchContext),
    Idle,
    Done,
}

/// Runs processes round-robin until every non-daemon process has ended and
/// every daemon is idle (blocked), then stops the daemons. When nothing is runnable but some process is blocked,
/// waits for an interrupt.
pub fn run() {
    timer::start();
    loop {
        let next = {
            let mut s = SCHED.lock();
            let n = s.procs.len();
            let start = s.last.map_or(0, |l| l + 1);
            let live = |p: &Process| matches!(p.state, State::Runnable | State::Blocked);
            // Daemons (the console driver) write to the UART only while
            // runnable; when none is, held-back kernel output can go out
            // without splitting one of their lines.
            let daemon_busy = s
                .procs
                .iter()
                .any(|p| p.daemon && p.state == State::Runnable);
            if !daemon_busy {
                console::flush();
            }
            // Daemons are stopped only once idle: a runnable daemon may hold
            // work it has accepted but not finished, such as a line of output
            // from a process that has since exited.
            if !daemon_busy && !s.procs.iter().any(|p| !p.daemon && live(p)) {
                stop_daemons(&mut s);
                Next::Done
            } else if let Some(i) = (0..n)
                .map(|k| (start + k) % n)
                .find(|&i| s.procs[i].state == State::Runnable)
            {
                s.current = Some(i);
                s.last = Some(i);
                memory::activate(s.procs[i].page_table());
                Next::Run(
                    &mut s.sched_ctx as *mut SwitchContext,
                    &s.procs[i].switch as *const SwitchContext,
                )
            } else {
                Next::Idle
            }
        };
        match next {
            Next::Done => break,
            Next::Idle => {
                // Interrupts taken here run trap_handler on this stack; the
                // lock is not held. An interrupt between enabling and wfi is
                // handled before wfi, which then sleeps until the next tick.
                trap::enable_interrupts();
                // SAFETY: wfi only waits.
                unsafe { asm!("wfi") };
                trap::disable_interrupts();
            }
            Next::Run(save, load) => {
                // SAFETY: both contexts live in the static scheduler
                // (processes are boxed, so their addresses are stable); the
                // lock is released.
                unsafe { __switch(save, load) };
                // Leave the process's address space before its tables can be
                // freed.
                memory::activate_kernel();
                let mut s = SCHED.lock();
                let i = s
                    .current
                    .take()
                    .expect("returned to scheduler without a current process");
                if matches!(s.procs[i].state, State::Exited(_) | State::Killed) {
                    reap(&mut s, i);
                }
            }
        }
    }
    timer::stop();
}

fn stop_daemons(k: &mut Kernel) {
    for i in 0..k.procs.len() {
        if k.procs[i].daemon && matches!(k.procs[i].state, State::Runnable | State::Blocked) {
            println!(
                "proc: stopping daemon pid {} ({})",
                k.procs[i].pid, k.procs[i].name
            );
            k.procs[i].state = State::Killed;
            reap(k, i);
        }
    }
    for line in &k.objects.irqs {
        plic::disable(line.irq);
    }
}

pub struct Summary {
    pub stopped: usize,
    pub exited: usize,
    pub killed: usize,
    pub preemptions: u64,
}

/// Removes all finished processes and reports how they ended.
pub fn collect() -> Summary {
    let mut s = SCHED.lock();
    assert!(
        s.procs.iter().all(|p| p.state != State::Runnable),
        "collect with live processes"
    );
    let summary = Summary {
        exited: s
            .procs
            .iter()
            .filter(|p| matches!(p.state, State::Exited(_)))
            .count(),
        killed: s
            .procs
            .iter()
            .filter(|p| p.state == State::Killed && !p.daemon)
            .count(),
        stopped: s.procs.iter().filter(|p| p.daemon).count(),
        preemptions: s.preemptions,
    };
    s.procs = Vec::new();
    s.last = None;
    assert_eq!(
        s.caps.live_nodes(),
        0,
        "capabilities outlived their processes"
    );
    assert_eq!(
        s.objects.live_count(),
        0,
        "objects outlived their capabilities"
    );
    s.caps
        .check_invariants()
        .expect("capability space invariants");
    s.objects = Objects::new();
    summary
}
