//! Spinlock that masks supervisor interrupts while held.
//!
//! On a single hart this makes critical sections atomic with respect to trap
//! handlers; the atomic flag is what will make it correct once more harts run.
//! Lock order, outermost first: scheduler -> heap -> kernel page table ->
//! frames. The console lock is a leaf.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

pub struct IrqSpinLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// SAFETY: access to `data` is serialised by `locked`.
unsafe impl<T: Send> Sync for IrqSpinLock<T> {}

pub struct Guard<'a, T> {
    lock: &'a IrqSpinLock<T>,
    irqs_were_enabled: bool,
}

impl<T> IrqSpinLock<T> {
    pub const fn new(value: T) -> Self {
        IrqSpinLock {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(value),
        }
    }

    pub fn lock(&self) -> Guard<'_, T> {
        let irqs_were_enabled = crate::trap::disable_interrupts();
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        Guard {
            lock: self,
            irqs_were_enabled,
        }
    }

    /// Like `lock`, but gives up instead of spinning if the lock is held.
    pub fn try_lock(&self) -> Option<Guard<'_, T>> {
        let irqs_were_enabled = crate::trap::disable_interrupts();
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            Some(Guard {
                lock: self,
                irqs_were_enabled,
            })
        } else {
            crate::trap::restore_interrupts(irqs_were_enabled);
            None
        }
    }
}

impl<T> Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the guard proves the lock is held.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the guard proves the lock is held.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
        crate::trap::restore_interrupts(self.irqs_were_enabled);
    }
}
