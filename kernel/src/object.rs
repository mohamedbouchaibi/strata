//! Kernel objects named by capabilities.
//!
//! Endpoints, notifications and device memory are created at boot; reply
//! objects by `call`. Each is destroyed when the last capability to it is
//! deleted. Interrupt lines are fixed for the boot run.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use kcore::Region;

/// Synchronous rendezvous point. At most one queue is non-empty at a time.
#[derive(Default)]
pub struct Endpoint {
    /// Process indices blocked in send or call, oldest first.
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

/// The right to answer one `call`.
pub struct Reply {
    /// The caller waiting for the answer; None once answered or if the
    /// caller is gone.
    pub caller: Option<usize>,
}

#[derive(Default)]
pub struct Objects {
    pub endpoints: Vec<Option<Endpoint>>,
    pub notifications: Vec<Option<Notification>>,
    /// Device registers a driver can map.
    pub devices: Vec<Option<Region>>,
    pub irqs: Vec<IrqLine>,
    pub replies: Vec<Option<Reply>>,
}

impl Objects {
    pub const fn new() -> Self {
        Objects {
            endpoints: Vec::new(),
            notifications: Vec::new(),
            devices: Vec::new(),
            irqs: Vec::new(),
            replies: Vec::new(),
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

    pub fn new_device(&mut self, r: Region) -> u32 {
        self.devices.push(Some(r));
        (self.devices.len() - 1) as u32
    }

    /// Reuses a free slot, so the table stays as large as the most calls
    /// ever waiting at once.
    pub fn new_reply(&mut self, caller: usize) -> u32 {
        let r = Some(Reply {
            caller: Some(caller),
        });
        match self.replies.iter().position(Option::is_none) {
            Some(i) => {
                self.replies[i] = r;
                i as u32
            }
            None => {
                self.replies.push(r);
                (self.replies.len() - 1) as u32
            }
        }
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

    pub fn device(&self, id: u32) -> Region {
        self.devices[id as usize].expect("capability to destroyed device memory")
    }

    pub fn reply(&mut self, id: u32) -> &mut Reply {
        self.replies[id as usize]
            .as_mut()
            .expect("capability to a destroyed reply object")
    }

    pub fn live_count(&self) -> usize {
        self.endpoints.iter().flatten().count()
            + self.notifications.iter().flatten().count()
            + self.devices.iter().flatten().count()
            + self.replies.iter().flatten().count()
    }
}
