//! Capability spaces: per-process tables of handles to kernel objects, and the
//! derivation tree that makes revocation possible.
//!
//! A handle is an integer chosen by the kernel and held by untrusted code. It
//! encodes a slot index (bits 0..16) and the slot's generation (bits 16..48).
//! Every use is validated: index in range, slot occupied, generation equal.
//! Freeing a slot bumps its generation, so an old handle to a reused slot is
//! rejected as stale rather than silently naming a different capability.
//! Handle 0 is never valid (generations start at 1).
//!
//! Rights can only shrink. Copying a capability (deriving a child, here or in
//! another table) requires GRANT; a capability without GRANT can only be
//! moved, so the set of capabilities descending from it never grows.
//! Revoking a capability deletes all of its descendants, wherever they are.
//! Deleting a capability re-parents its children to its own parent.
//!
//! Invariants, checked by `check_invariants` and the tests:
//! - every live node is referenced by exactly one occupied slot, and that
//!   slot refers back to it;
//! - a child's rights are a subset of its parent's;
//! - parent links point at live nodes and contain no cycles;
//! - a non-zero badge is never changed by derivation.

use core::fmt;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Rights(pub u32);

impl Rights {
    pub const NONE: Rights = Rights(0);
    pub const READ: Rights = Rights(1 << 0);
    pub const WRITE: Rights = Rights(1 << 1);
    pub const SEND: Rights = Rights(1 << 2);
    pub const RECV: Rights = Rights(1 << 3);
    pub const GRANT: Rights = Rights(1 << 4);
    pub const ALL: Rights = Rights(0x1f);

    pub const fn union(self, o: Rights) -> Rights {
        Rights(self.0 | o.0)
    }
    pub const fn contains(self, o: Rights) -> bool {
        self.0 & o.0 == o.0
    }
    pub const fn is_valid(self) -> bool {
        self.0 & !Self::ALL.0 == 0
    }
}

impl fmt::Debug for Rights {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (r, c) in [
            (Self::READ, 'r'),
            (Self::WRITE, 'w'),
            (Self::SEND, 's'),
            (Self::RECV, 'v'),
            (Self::GRANT, 'g'),
        ] {
            fmt::Write::write_char(f, if self.contains(r) { c } else { '-' })?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Endpoint,
    Notification,
    DeviceMemory,
    Irq,
    DebugLog,
    /// One-shot right to answer a `call`; created by the kernel.
    Reply,
}

impl Kind {
    /// ABI encoding (kcore::abi::kind).
    pub const fn code(self) -> usize {
        match self {
            Kind::Endpoint => 1,
            Kind::Notification => 2,
            Kind::DeviceMemory => 3,
            Kind::Irq => 4,
            Kind::DebugLog => 5,
            Kind::Reply => 6,
        }
    }
}

/// A kernel object: its kind and an index into the kernel's table for that kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Object {
    pub kind: Kind,
    pub id: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cap {
    pub object: Object,
    pub rights: Rights,
    /// Identifies the holder to the object's other users (e.g. delivered with
    /// IPC messages). 0 means unbadged.
    pub badge: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CapError {
    /// Handle 0, or a slot index outside the table.
    InvalidHandle,
    /// Slot empty or generation mismatch: deleted, moved, revoked or reused.
    Stale,
    WrongKind,
    /// The capability lacks a right the operation needs.
    Denied,
    /// Derivation would add rights.
    Amplify,
    /// Copy or derive from a capability without GRANT.
    NoGrant,
    /// Re-badging an already badged capability.
    AlreadyBadged,
    TableFull,
    OutOfNodes,
}

const NO_NODE: u16 = u16::MAX;

#[derive(Clone, Copy)]
struct Node {
    cap: Cap,
    parent: u16,
    table: u16,
    slot: u16,
    live: bool,
}

#[derive(Clone, Copy)]
struct Slot {
    node: u16,
    gen: u32,
}

const EMPTY_NODE: Node = Node {
    cap: Cap {
        object: Object {
            kind: Kind::DebugLog,
            id: 0,
        },
        rights: Rights::NONE,
        badge: 0,
    },
    parent: NO_NODE,
    table: 0,
    slot: 0,
    live: false,
};
const EMPTY_SLOT: Slot = Slot {
    node: NO_NODE,
    gen: 1,
};

pub fn handle(slot: usize, gen: u32) -> usize {
    (gen as usize) << 16 | slot
}

/// `T` tables of `S` slots sharing a pool of `N` capability nodes.
pub struct CapSpace<const T: usize, const S: usize, const N: usize> {
    slots: [[Slot; S]; T],
    nodes: [Node; N],
}

impl<const T: usize, const S: usize, const N: usize> Default for CapSpace<T, S, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const T: usize, const S: usize, const N: usize> CapSpace<T, S, N> {
    pub const fn new() -> Self {
        assert!(S <= 1 << 16 && N < NO_NODE as usize && T <= u16::MAX as usize);
        CapSpace {
            slots: [[EMPTY_SLOT; S]; T],
            nodes: [EMPTY_NODE; N],
        }
    }

    fn resolve(&self, table: usize, h: usize) -> Result<u16, CapError> {
        let idx = h & 0xffff;
        let gen = (h >> 16) as u32;
        if h == 0 || h >> 48 != 0 || idx >= S {
            return Err(CapError::InvalidHandle);
        }
        let slot = self.slots[table][idx];
        if slot.node == NO_NODE || slot.gen != gen {
            return Err(CapError::Stale);
        }
        Ok(slot.node)
    }

    pub fn get(&self, table: usize, h: usize) -> Result<Cap, CapError> {
        Ok(self.nodes[self.resolve(table, h)? as usize].cap)
    }

    /// Validates a handle for an operation needing `kind` and `rights`.
    pub fn check(
        &self,
        table: usize,
        h: usize,
        kind: Kind,
        rights: Rights,
    ) -> Result<Cap, CapError> {
        let cap = self.get(table, h)?;
        if cap.object.kind != kind {
            return Err(CapError::WrongKind);
        }
        if !cap.rights.contains(rights) {
            return Err(CapError::Denied);
        }
        Ok(cap)
    }

    fn alloc_node(&mut self) -> Result<u16, CapError> {
        self.nodes
            .iter()
            .position(|n| !n.live)
            .map(|i| i as u16)
            .ok_or(CapError::OutOfNodes)
    }

    fn free_slot(&self, table: usize) -> Result<usize, CapError> {
        self.slots[table]
            .iter()
            .position(|s| s.node == NO_NODE)
            .ok_or(CapError::TableFull)
    }

    fn place(&mut self, table: usize, node: u16) -> Result<usize, CapError> {
        let idx = self.free_slot(table)?;
        self.slots[table][idx].node = node;
        let n = &mut self.nodes[node as usize];
        n.table = table as u16;
        n.slot = idx as u16;
        Ok(handle(idx, self.slots[table][idx].gen))
    }

    fn clear_slot(&mut self, table: usize, idx: usize) {
        let s = &mut self.slots[table][idx];
        s.node = NO_NODE;
        s.gen = s.gen.wrapping_add(1).max(1);
    }

    fn new_node(&mut self, table: usize, cap: Cap, parent: u16) -> Result<usize, CapError> {
        let node = self.alloc_node()?;
        self.free_slot(table)?;
        self.nodes[node as usize] = Node {
            cap,
            parent,
            table: 0,
            slot: 0,
            live: true,
        };
        self.place(table, node)
    }

    /// Creates an original capability (no parent). Kernel use only.
    pub fn insert_root(&mut self, table: usize, cap: Cap) -> Result<usize, CapError> {
        self.new_node(table, cap, NO_NODE)
    }

    /// Creates a child of `h` with `rights` (a subset) in `to_table`. A badge
    /// may be set only on an unbadged source; `None` keeps the source badge.
    pub fn derive(
        &mut self,
        table: usize,
        h: usize,
        to_table: usize,
        rights: Rights,
        badge: Option<u64>,
    ) -> Result<usize, CapError> {
        let src = self.resolve(table, h)?;
        let cap = self.nodes[src as usize].cap;
        if !cap.rights.contains(Rights::GRANT) {
            return Err(CapError::NoGrant);
        }
        if !rights.is_valid() || !cap.rights.contains(rights) {
            return Err(CapError::Amplify);
        }
        let badge = match badge {
            Some(b) if cap.badge != 0 && b != cap.badge => return Err(CapError::AlreadyBadged),
            Some(b) => b,
            None => cap.badge,
        };
        self.new_node(
            to_table,
            Cap {
                rights,
                badge,
                ..cap
            },
            src,
        )
    }

    /// Moves the capability to `to_table`. The old handle becomes stale; the
    /// capability keeps its place in the derivation tree.
    pub fn move_to(&mut self, table: usize, h: usize, to_table: usize) -> Result<usize, CapError> {
        let node = self.resolve(table, h)?;
        self.free_slot(to_table)?;
        let old = self.nodes[node as usize].slot as usize;
        self.clear_slot(table, old);
        self.place(to_table, node)
    }

    /// Whether any capability to `object` carries all of `rights`.
    pub fn holds(&self, object: Object, rights: Rights) -> bool {
        self.nodes
            .iter()
            .any(|n| n.live && n.cap.object == object && n.cap.rights.contains(rights))
    }

    fn refs(&self, object: Object) -> usize {
        self.nodes
            .iter()
            .filter(|n| n.live && n.cap.object == object)
            .count()
    }

    fn remove_node(&mut self, node: u16) {
        let n = self.nodes[node as usize];
        for c in self.nodes.iter_mut() {
            if c.live && c.parent == node {
                c.parent = n.parent;
            }
        }
        self.clear_slot(n.table as usize, n.slot as usize);
        self.nodes[node as usize].live = false;
    }

    /// Deletes one capability. Returns its object and whether that was the
    /// last capability to it (the caller may then destroy the object).
    pub fn delete(&mut self, table: usize, h: usize) -> Result<(Object, bool), CapError> {
        let node = self.resolve(table, h)?;
        let object = self.nodes[node as usize].cap.object;
        self.remove_node(node);
        Ok((object, self.refs(object) == 0))
    }

    fn is_descendant(&self, mut node: u16, ancestor: u16) -> bool {
        for _ in 0..N {
            node = self.nodes[node as usize].parent;
            if node == NO_NODE {
                return false;
            }
            if node == ancestor {
                return true;
            }
        }
        false
    }

    /// Deletes every descendant of `h` (not `h` itself). Returns how many.
    /// Never removes the last capability to an object, since `h` remains.
    pub fn revoke(&mut self, table: usize, h: usize) -> Result<usize, CapError> {
        let root = self.resolve(table, h)?;
        let mut doomed = [false; N];
        for i in 0..N {
            doomed[i] = self.nodes[i].live && self.is_descendant(i as u16, root);
        }
        let mut count = 0;
        for (i, &d) in doomed.iter().enumerate() {
            if d {
                let n = self.nodes[i];
                self.clear_slot(n.table as usize, n.slot as usize);
                self.nodes[i].live = false;
                count += 1;
            }
        }
        Ok(count)
    }

    /// Deletes every capability in `table`, calling `dead(object)` for each
    /// object whose last capability went away.
    pub fn clear_table(&mut self, table: usize, mut dead: impl FnMut(Object)) {
        for idx in 0..S {
            let node = self.slots[table][idx].node;
            if node != NO_NODE {
                let object = self.nodes[node as usize].cap.object;
                self.remove_node(node);
                if self.refs(object) == 0 {
                    dead(object);
                }
            }
        }
    }

    /// Prepares an empty table for a new owner: resets slot generations so the
    /// owner's initial handles are predictable (`abi::initial_handle`). Old
    /// handles are meaningless to the new owner, so no staleness is lost.
    /// Returns false (and does nothing) if the table is not empty.
    pub fn reset_table(&mut self, table: usize) -> bool {
        if self.slots[table].iter().any(|s| s.node != NO_NODE) {
            return false;
        }
        self.slots[table] = [EMPTY_SLOT; S];
        true
    }

    /// Live capabilities in `table`, as (handle, cap).
    pub fn entries(&self, table: usize) -> impl Iterator<Item = (usize, Cap)> + '_ {
        self.slots[table]
            .iter()
            .enumerate()
            .filter(|(_, s)| s.node != NO_NODE)
            .map(|(i, s)| (handle(i, s.gen), self.nodes[s.node as usize].cap))
    }

    pub fn live_nodes(&self) -> usize {
        self.nodes.iter().filter(|n| n.live).count()
    }

    /// Checks the structural invariants listed in the module documentation.
    pub fn check_invariants(&self) -> Result<(), &'static str> {
        for (t, table) in self.slots.iter().enumerate() {
            for (i, s) in table.iter().enumerate() {
                if s.gen == 0 {
                    return Err("generation 0");
                }
                if s.node != NO_NODE {
                    let n = &self.nodes[s.node as usize];
                    if !n.live || n.table as usize != t || n.slot as usize != i {
                        return Err("slot does not match its node");
                    }
                }
            }
        }
        for (i, n) in self.nodes.iter().enumerate() {
            if !n.live {
                continue;
            }
            if self.slots[n.table as usize][n.slot as usize].node as usize != i {
                return Err("live node not referenced by its slot");
            }
            if n.parent != NO_NODE {
                let p = &self.nodes[n.parent as usize];
                if !p.live {
                    return Err("parent not live");
                }
                if !p.cap.rights.contains(n.cap.rights) {
                    return Err("child has rights its parent lacks");
                }
                if p.cap.object != n.cap.object {
                    return Err("child names a different object");
                }
                if p.cap.badge != 0 && p.cap.badge != n.cap.badge {
                    return Err("badge changed by derivation");
                }
                // Cycle check: walking up must terminate.
                let mut cur = n.parent;
                let mut steps = 0;
                while cur != NO_NODE {
                    cur = self.nodes[cur as usize].parent;
                    steps += 1;
                    if steps > N {
                        return Err("parent cycle");
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    type Space = CapSpace<4, 8, 32>;
    const EP: Object = Object {
        kind: Kind::Endpoint,
        id: 7,
    };
    const NT: Object = Object {
        kind: Kind::Notification,
        id: 1,
    };
    const SR: Rights = Rights::SEND.union(Rights::RECV);
    const SRG: Rights = SR.union(Rights::GRANT);

    fn root(s: &mut Space, t: usize, rights: Rights) -> usize {
        s.insert_root(
            t,
            Cap {
                object: EP,
                rights,
                badge: 0,
            },
        )
        .unwrap()
    }

    #[test]
    fn handle_validation_errors_are_distinct() {
        let mut s = Space::new();
        let h = root(&mut s, 0, SR);
        assert_eq!(s.get(0, 0), Err(CapError::InvalidHandle));
        assert_eq!(s.get(0, handle(8, 1)), Err(CapError::InvalidHandle));
        assert_eq!(s.get(0, 1 << 50), Err(CapError::InvalidHandle));
        assert_eq!(s.get(0, handle(1, 1)), Err(CapError::Stale), "empty slot");
        assert_eq!(
            s.get(0, h + (1 << 16)),
            Err(CapError::Stale),
            "wrong generation"
        );
        assert_eq!(
            s.get(1, h),
            Err(CapError::Stale),
            "handle from another table"
        );
        assert_eq!(
            s.check(0, h, Kind::Notification, Rights::NONE),
            Err(CapError::WrongKind)
        );
        assert_eq!(
            s.check(0, h, Kind::Endpoint, Rights::GRANT),
            Err(CapError::Denied)
        );
        assert!(s.check(0, h, Kind::Endpoint, Rights::SEND).is_ok());
    }

    #[test]
    fn holds_tracks_rights_across_tables() {
        let mut s = Space::new();
        let g = root(&mut s, 0, SRG);
        let send = s.derive(0, g, 1, Rights::SEND, Some(1)).unwrap();
        assert!(s.holds(EP, Rights::RECV));
        assert!(s.holds(EP, Rights::SEND));
        assert!(!s.holds(NT, Rights::NONE));
        s.delete(0, g).unwrap();
        assert!(!s.holds(EP, Rights::RECV), "only the send-only child left");
        assert!(s.holds(EP, Rights::SEND));
        s.delete(1, send).unwrap();
        assert!(!s.holds(EP, Rights::NONE));
    }

    #[test]
    fn deleted_slot_reuse_does_not_revive_old_handle() {
        let mut s = Space::new();
        let h = root(&mut s, 0, SR);
        assert_eq!(s.delete(0, h), Ok((EP, true)));
        assert_eq!(s.get(0, h), Err(CapError::Stale));
        let h2 = s
            .insert_root(
                0,
                Cap {
                    object: NT,
                    rights: SR,
                    badge: 0,
                },
            )
            .unwrap();
        assert_eq!(h & 0xffff, h2 & 0xffff, "same slot reused");
        assert_ne!(h, h2);
        assert_eq!(s.get(0, h), Err(CapError::Stale));
    }

    #[test]
    fn derivation_rules() {
        let mut s = Space::new();
        let g = root(&mut s, 0, SRG);
        let send = s.derive(0, g, 0, Rights::SEND, Some(42)).unwrap();
        assert_eq!(s.get(0, send).unwrap().badge, 42);
        assert_eq!(s.get(0, send).unwrap().rights, Rights::SEND);
        // Without GRANT nothing can be derived, not even fewer rights.
        assert_eq!(
            s.derive(0, send, 0, Rights::NONE, None),
            Err(CapError::NoGrant)
        );
        // Amplification refused, also with unknown bits.
        let sg = s
            .derive(0, g, 0, Rights::SEND.union(Rights::GRANT), Some(5))
            .unwrap();
        assert_eq!(s.derive(0, sg, 0, SR, None), Err(CapError::Amplify));
        assert_eq!(
            s.derive(0, sg, 0, Rights(1 << 20), None),
            Err(CapError::Amplify)
        );
        // A badge cannot be changed once set, but may be restated.
        assert_eq!(
            s.derive(0, sg, 0, Rights::SEND, Some(6)),
            Err(CapError::AlreadyBadged)
        );
        assert!(s.derive(0, sg, 0, Rights::SEND, Some(5)).is_ok());
        assert!(
            s.derive(0, sg, 1, Rights::SEND, None).is_ok(),
            "copy into another table"
        );
        s.check_invariants().unwrap();
    }

    #[test]
    fn move_invalidates_source_and_keeps_lineage() {
        let mut s = Space::new();
        let g = root(&mut s, 0, SRG);
        let child = s.derive(0, g, 0, Rights::SEND, None).unwrap();
        let moved = s.move_to(0, child, 1).unwrap();
        assert_eq!(s.get(0, child), Err(CapError::Stale));
        assert_eq!(s.get(1, moved).unwrap().rights, Rights::SEND);
        // Still a descendant: revoking the parent removes it from table 1.
        assert_eq!(s.revoke(0, g), Ok(1));
        assert_eq!(s.get(1, moved), Err(CapError::Stale));
        assert!(s.get(0, g).is_ok(), "revoke keeps the revoker");
        s.check_invariants().unwrap();
    }

    #[test]
    fn revoke_reaches_grandchildren_across_tables() {
        let mut s = Space::new();
        let g = root(&mut s, 0, SRG);
        let other = root(&mut s, 3, SRG); // independent root to the same object
        let c1 = s.derive(0, g, 1, SRG, None).unwrap();
        let c2 = s.derive(1, c1, 2, Rights::SEND, None).unwrap();
        let unrelated = s.derive(3, other, 3, Rights::SEND, None).unwrap();
        assert_eq!(s.revoke(1, c1), Ok(1));
        assert_eq!(s.get(2, c2), Err(CapError::Stale));
        assert!(s.get(1, c1).is_ok());
        assert_eq!(s.revoke(0, g), Ok(1));
        assert_eq!(s.get(1, c1), Err(CapError::Stale));
        assert!(s.get(3, unrelated).is_ok(), "other lineage untouched");
        s.check_invariants().unwrap();
    }

    #[test]
    fn delete_reparents_children() {
        let mut s = Space::new();
        let g = root(&mut s, 0, SRG);
        let mid = s.derive(0, g, 1, SRG, None).unwrap();
        let leaf = s.derive(1, mid, 2, Rights::SEND, None).unwrap();
        assert_eq!(s.delete(1, mid), Ok((EP, false)));
        s.check_invariants().unwrap();
        // The leaf now hangs off g, so revoking g still reaches it.
        assert_eq!(s.revoke(0, g), Ok(1));
        assert_eq!(s.get(2, leaf), Err(CapError::Stale));
    }

    #[test]
    fn reset_table_only_when_empty() {
        let mut s = Space::new();
        let h = root(&mut s, 2, SR);
        assert!(!s.reset_table(2));
        s.delete(2, h).unwrap();
        assert!(s.reset_table(2));
        assert_eq!(root(&mut s, 2, SR), handle(0, 1));
    }

    #[test]
    fn capacity_limits() {
        let mut s = Space::new();
        let g = root(&mut s, 0, SRG);
        for _ in 1..8 {
            s.derive(0, g, 0, SR, None).unwrap();
        }
        assert_eq!(s.derive(0, g, 0, SR, None), Err(CapError::TableFull));
        let x = s.derive(0, g, 1, SR, None).unwrap();
        // Moving into a full table fails and leaves the source intact.
        assert_eq!(s.move_to(1, x, 0), Err(CapError::TableFull));
        assert!(s.get(1, x).is_ok());
        let mut s = CapSpace::<1, 8, 3>::new();
        let g = s
            .insert_root(
                0,
                Cap {
                    object: EP,
                    rights: SRG,
                    badge: 0,
                },
            )
            .unwrap();
        s.derive(0, g, 0, SR, None).unwrap();
        s.derive(0, g, 0, SR, None).unwrap();
        assert_eq!(s.derive(0, g, 0, SR, None), Err(CapError::OutOfNodes));
    }

    #[test]
    fn clear_table_reports_dead_objects() {
        let mut s = Space::new();
        let a = root(&mut s, 0, SRG);
        s.derive(0, a, 1, Rights::SEND, None).unwrap();
        s.insert_root(
            0,
            Cap {
                object: NT,
                rights: SR,
                badge: 0,
            },
        )
        .unwrap();
        let mut dead = Vec::new();
        s.clear_table(0, |o| dead.push(o));
        assert_eq!(dead, [NT], "EP still referenced from table 1");
        s.clear_table(1, |o| dead.push(o));
        assert_eq!(dead, [NT, EP]);
        assert_eq!(s.live_nodes(), 0);
        s.check_invariants().unwrap();
    }

    /// Random operations checked against an independent model of the
    /// derivation tree. After each step the invariants hold, every handle the
    /// model considers live resolves, and revoke removes exactly the model's
    /// descendants.
    #[test]
    fn random_operations_match_model() {
        #[derive(Clone, Copy)]
        struct M {
            id: usize,
            table: usize,
            handle: usize,
            parent: Option<usize>,
            rights: Rights,
        }
        fn descends(model: &[M], mut id: usize, anc: usize) -> bool {
            while let Some(p) = model.iter().find(|m| m.id == id).and_then(|m| m.parent) {
                if p == anc {
                    return true;
                }
                id = p;
            }
            false
        }
        let mut s = CapSpace::<4, 16, 48>::new();
        let mut model: Vec<M> = Vec::new();
        let mut retired: Vec<(usize, usize)> = Vec::new();
        let mut next_id = 0;
        let mut rng = 0x1234_5678_9abc_def1u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        for step in 0..20_000 {
            let r = next();
            let t = (r % 4) as usize;
            let pick = (!model.is_empty()).then(|| (r >> 8) as usize % model.len());
            match (r >> 4) % 6 {
                0 => {
                    let rights = Rights((r >> 20) as u32 & 0x1f);
                    if let Ok(h) = s.insert_root(
                        t,
                        Cap {
                            object: EP,
                            rights,
                            badge: 0,
                        },
                    ) {
                        model.push(M {
                            id: next_id,
                            table: t,
                            handle: h,
                            parent: None,
                            rights,
                        });
                        next_id += 1;
                    }
                }
                1 => {
                    let Some(i) = pick else { continue };
                    let src = model[i];
                    let rights = Rights((r >> 24) as u32 & 0x1f);
                    let res = s.derive(src.table, src.handle, t, rights, None);
                    let allowed = src.rights.contains(Rights::GRANT) && src.rights.contains(rights);
                    if allowed {
                        assert!(
                            matches!(res, Ok(_) | Err(CapError::TableFull | CapError::OutOfNodes)),
                            "permitted derive failed at step {step}: {res:?}"
                        );
                    } else {
                        assert!(
                            res.is_err(),
                            "derive allowed without GRANT or with amplification at step {step}"
                        );
                    }
                    if let Ok(h) = res {
                        model.push(M {
                            id: next_id,
                            table: t,
                            handle: h,
                            parent: Some(src.id),
                            rights,
                        });
                        next_id += 1;
                    }
                }
                2 => {
                    let Some(i) = pick else { continue };
                    let m = model[i];
                    if let Ok(h) = s.move_to(m.table, m.handle, t) {
                        retired.push((m.table, m.handle));
                        model[i].table = t;
                        model[i].handle = h;
                    }
                }
                3 => {
                    let Some(i) = pick else { continue };
                    let m = model.remove(i);
                    s.delete(m.table, m.handle).unwrap();
                    retired.push((m.table, m.handle));
                    for c in model.iter_mut().filter(|c| c.parent == Some(m.id)) {
                        c.parent = m.parent;
                    }
                }
                4 => {
                    let Some(i) = pick else { continue };
                    let root = model[i];
                    let (gone, keep): (Vec<M>, Vec<M>) =
                        model.iter().partition(|m| descends(&model, m.id, root.id));
                    assert_eq!(
                        s.revoke(root.table, root.handle),
                        Ok(gone.len()),
                        "step {step}"
                    );
                    for g in &gone {
                        assert_eq!(
                            s.get(g.table, g.handle),
                            Err(CapError::Stale),
                            "step {step}"
                        );
                        retired.push((g.table, g.handle));
                    }
                    model = keep;
                }
                _ => {
                    let Some(i) = pick else { continue };
                    let m = model[i];
                    assert_eq!(s.get(m.table, m.handle).map(|c| c.rights), Ok(m.rights));
                }
            }
            s.check_invariants()
                .unwrap_or_else(|e| panic!("step {step}: {e}"));
            assert_eq!(s.live_nodes(), model.len(), "step {step}");
            for m in &model {
                assert!(
                    s.get(m.table, m.handle).is_ok(),
                    "live handle lost at step {step}"
                );
            }
            for &(rt, rh) in retired.iter().rev().take(64) {
                assert_eq!(
                    s.get(rt, rh),
                    Err(CapError::Stale),
                    "retired handle revived at step {step}"
                );
            }
        }
        assert!(next_id > 1000, "too few capabilities created: {next_id}");
    }
}
