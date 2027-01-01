//! Shared-frame aliases retain a per-lease identity until the last alias is gone.

pub(super) struct SharedFrames {
    users: &'static mut [u32],
    identities: &'static mut [u64],
    used: usize,
}

impl SharedFrames {
    pub(super) fn new(users: &'static mut [u32], identities: &'static mut [u64]) -> Self {
        assert_eq!(users.len(), identities.len());
        Self {
            users,
            identities,
            used: 0,
        }
    }

    pub(super) fn occupy(&mut self, frame: usize, identity: u64) {
        assert_ne!(identity, 0);
        assert_eq!(self.users[frame], 0);
        assert_eq!(self.identities[frame], 0);
        self.identities[frame] = identity;
        self.used += 1;
    }

    pub(super) fn retain(&mut self, frame: usize) {
        assert_ne!(self.identities[frame], 0);
        self.users[frame] = self.users[frame]
            .checked_add(1)
            .expect("shared frame aliases");
    }

    /// Return whether dropping a live alias ends this lease.
    pub(super) fn release(&mut self, frame: usize) -> bool {
        let remaining = self.users[frame]
            .checked_sub(1)
            .expect("shared frame alias");
        self.users[frame] = remaining;
        if remaining == 0 {
            self.identities[frame] = 0;
            self.used -= 1;
        }
        remaining == 0
    }

    pub(super) fn users(&self, frame: usize) -> u32 {
        self.users[frame]
    }

    pub(super) fn identity(&self, frame: usize) -> u64 {
        assert!(self.users(frame) != 0);
        self.identities[frame]
    }

    pub(super) fn used(&self) -> usize {
        self.used
    }

    #[cfg(any(test, feature = "diagnostics"))]
    pub(super) fn capacity(&self) -> usize {
        self.users.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_identity_survives_fork_and_changes_when_the_frame_is_reused() {
        let count = 1 << 17;
        let mut frames = SharedFrames::new(
            Box::leak(vec![0; count].into_boxed_slice()),
            Box::leak(vec![0; count].into_boxed_slice()),
        );
        let frame = count - 1;
        assert_eq!(frames.capacity(), count);
        frames.occupy(frame, 42);
        frames.retain(frame);
        frames.retain(frame);
        assert_eq!(frames.used(), 1);
        assert!(!frames.release(frame));
        assert_eq!(frames.identity(frame), 42);
        assert!(frames.release(frame));
        assert_eq!(frames.used(), 0);
        frames.occupy(frame, 43);
        frames.retain(frame);
        assert_eq!(frames.identity(frame), 43);
        assert!(frames.release(frame));
    }
}
