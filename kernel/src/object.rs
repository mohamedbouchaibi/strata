//! Kernel objects named by capabilities.
//!
//! Endpoints and notifications are created at boot and destroyed when the
//! last capability to them is deleted. Device memory regions and interrupt
//! lines are fixed for the life of the system.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use kcore::Region;

/// Synchronous rendezvous point. At most one queue is non-empty at a time.
#[derive(Default)]
pub struct Endpoint {
    /// Process indices blocked in send, oldest first.
    pub senders: VecDeque<usize>,
    /// Process indices blocked in recv, oldest first.
    pub receivers: VecDeque<usize>,
}

/// A word of pending bits, with at most one waiter and one bound process.
#[derive(Default)]
pub struct Notification {
    pub bits: u64,
    pub waiter: Option<usize>,
    pub bound: Option<usize>,
}

pub struct IrqLine {
    pub irq: u32,
    pub notification: u32,
    pub bit: u64,
    /// Claimed from the PLIC and not yet completed by irq_ack.
    pub claimed: bool,
}

#[derive(Default)]
pub struct Objects {
    pub endpoints: Vec<Option<Endpoint>>,
    pub notifications: Vec<Option<Notification>>,
    pub devices: Vec<Region>,
    pub irqs: Vec<IrqLine>,
}

impl Objects {
    pub const fn new() -> Self {
        Objects {
            endpoints: Vec::new(),
            notifications: Vec::new(),
            devices: Vec::new(),
            irqs: Vec::new(),
        }
    }

    pub fn new_endpoint(&mut self) -> u32 {
        self.endpoints.push(Some(Endpoint::default()));
        (self.endpoints.len() - 1) as u32
    }

    pub fn new_notification(&mut self) -> u32 {
        self.notifications.push(Some(Notification::default()));
        (self.notifications.len() - 1) as u32
    }

    pub fn endpoint(&mut self, id: u32) -> &mut Endpoint {
        self.endpoints[id as usize]
            .as_mut()
            .expect("capability to a destroyed endpoint")
    }

    pub fn notification(&mut self, id: u32) -> &mut Notification {
        self.notifications[id as usize]
            .as_mut()
            .expect("capability to a destroyed notification")
    }

    pub fn live_count(&self) -> usize {
        self.endpoints.iter().flatten().count() + self.notifications.iter().flatten().count()
    }
}
