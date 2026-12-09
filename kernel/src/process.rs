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

use crate::memory;
use crate::sync::IrqSpinLock;
use crate::syscall::{self, Outcome};
use crate::{println, timer, trap};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::arch::asm;
use kcore::abi::{USER_BASE, USER_STACK_SIZE, USER_STACK_TOP, USER_TOP};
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
    Exited(i32),
    Killed,
}

pub struct Process {
    pub pid: usize,
    pub name: &'static str,
    pub state: State,
    ctx: UserContext,
    switch: SwitchContext,
    pt: Option<PageTable>,
    kstack: usize,
}

impl Process {
    pub fn page_table(&self) -> &PageTable {
        self.pt.as_ref().expect("live process has a page table")
    }
}

struct Scheduler {
    // Boxed so a process's saved contexts keep their address when the Vec
    // grows: trap.s and __switch hold raw pointers to them.
    #[allow(clippy::vec_box)]
    procs: Vec<Box<Process>>,
    current: Option<usize>,
    last: Option<usize>,
    sched_ctx: SwitchContext,
    next_pid: usize,
    preemptions: u64,
}

static SCHED: IrqSpinLock<Scheduler> = IrqSpinLock::new(Scheduler {
    procs: Vec::new(),
    current: None,
    last: None,
    sched_ctx: SwitchContext::zeroed(),
    next_pid: 1,
    preemptions: 0,
});

#[derive(Debug)]
#[allow(dead_code)] // fields are read through Debug in boot diagnostics
pub enum SpawnError {
    Elf(ElfError),
    OutOfMemory,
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

/// Creates a process from an ELF image. It runs when the scheduler next runs.
pub fn spawn(name: &'static str, file: &[u8]) -> Result<usize, SpawnError> {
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
    let pid = s.next_pid;
    s.next_pid += 1;
    let mut p = Box::new(Process {
        pid,
        name,
        state: State::Runnable,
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
    // SAFETY: trap.s passes the current process's context, which lives in p.
    let ctx = unsafe { &mut *ctx };
    let (scause, stval): (usize, usize);
    // SAFETY: reading trap CSRs has no side effects.
    unsafe {
        asm!("csrr {}, scause", out(reg) scause);
        asm!("csrr {}, stval", out(reg) stval);
    }
    let code = scause & !(1 << 63);
    if scause >> 63 != 0 {
        match code {
            5 => {
                timer::on_interrupt();
                SCHED.lock().preemptions += 1;
                switch_to_scheduler(p);
            }
            _ => panic!("unexpected interrupt {code} from user mode"),
        }
    } else if code == 8 {
        ctx.sepc += 4;
        // SAFETY: p is the current process and is not otherwise borrowed.
        match syscall::dispatch(unsafe { &*p }, ctx) {
            Outcome::Return(v) => ctx.regs[10] = v as usize,
            Outcome::Yield => {
                ctx.regs[10] = 0;
                switch_to_scheduler(p);
            }
            Outcome::Exit(code) => {
                // SAFETY: as above.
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
        let pr = unsafe { &*p };
        println!(
            "proc: pid {} ({}) killed: {} at sepc={:#x} stval={:#x}",
            pr.pid,
            pr.name,
            trap::exception_name(code),
            ctx.sepc,
            stval
        );
        finish(p, State::Killed);
    }
    // SAFETY: ctx is this process's saved state; interrupts are off.
    unsafe { __return_to_user(ctx) }
}

fn reap(p: &mut Process) {
    if let Some(pt) = p.pt.take() {
        memory::destroy_user_page_table(pt);
    }
    if p.kstack != 0 {
        memory::free_kernel_stack(p.kstack);
        p.kstack = 0;
    }
}

/// Runs processes round-robin until none is runnable.
pub fn run() {
    timer::start();
    loop {
        let (save, load) = {
            let mut s = SCHED.lock();
            let n = s.procs.len();
            let start = s.last.map_or(0, |l| l + 1);
            let Some(i) = (0..n)
                .map(|k| (start + k) % n)
                .find(|&i| s.procs[i].state == State::Runnable)
            else {
                break;
            };
            s.current = Some(i);
            s.last = Some(i);
            memory::activate(s.procs[i].page_table());
            (
                &mut s.sched_ctx as *mut SwitchContext,
                &s.procs[i].switch as *const SwitchContext,
            )
        };
        // SAFETY: both contexts live in the static scheduler (processes are
        // boxed, so their addresses are stable); the lock is released.
        unsafe { __switch(save, load) };
        // Leave the process's address space before its tables can be freed.
        memory::activate_kernel();
        let mut s = SCHED.lock();
        let i = s
            .current
            .take()
            .expect("returned to scheduler without a current process");
        if s.procs[i].state != State::Runnable {
            reap(&mut s.procs[i]);
        }
    }
    timer::stop();
}

pub struct Summary {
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
        killed: s.procs.iter().filter(|p| p.state == State::Killed).count(),
        preemptions: s.preemptions,
    };
    s.procs = Vec::new();
    s.last = None;
    summary
}
