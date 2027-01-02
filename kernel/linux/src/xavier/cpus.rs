//! The firmware uses two affinity levels. Linux process masks continue to
//! use compact logical IDs, including across the first cluster boundary.
use super::{Board, Node, Tree, includes, wide, word};

/// The Xavier dev kit has four Carmel clusters with two CPUs apiece.
/// This layout is also the maximum for the Xavier Image on QEMU virt.
pub const MAX_CPUS: usize = 8;

impl Board {
    pub fn affinity(self, logical: usize) -> Option<usize> {
        if logical >= MAX_CPUS {
            return None;
        }
        Some(match self {
            Self::Xavier => ((logical / 2) << 8) | (logical % 2),
            Self::Virt => logical,
        })
    }
}

fn requested(bootargs: &[u8]) -> Option<usize> {
    let mut count = None;
    for token in bootargs.split(u8::is_ascii_whitespace) {
        if let Some(n) = token.strip_prefix(b"keruba.cpus=") {
            let value = match n {
                b"1" => 1,
                b"2" => 2,
                b"4" => 4,
                b"8" => 8,
                _ => return None,
            };
            count.replace(value).is_none().then_some(())?;
        }
    }
    Some(count.unwrap_or(1))
}

impl Node<'_> {
    fn processor(&self, board: Board) -> Option<usize> {
        let reg = self.reg?;
        match board {
            Board::Xavier => wide(reg),
            Board::Virt if reg.len() == 4 => word(reg, 0),
            _ => None,
        }
    }
}

impl Tree<'_> {
    pub(super) fn cpu_count(&self, board: Board, bootargs: &[u8]) -> Option<usize> {
        let count = requested(bootargs)?;
        if count == 1 {
            // The boot CPU was already identified by MIDR and MPIDR.
            return Some(count);
        }
        let cpus = self.cpus.as_ref()?;
        let (cells, model): (u32, &[u8]) = match board {
            Board::Xavier => (2, b"nvidia,carmel"),
            Board::Virt => (1, b"arm,cortex-a72"),
        };
        if !cpus.enabled()
            || cpus.addresses? != cells.to_be_bytes()
            || cpus.sizes? != 0u32.to_be_bytes()
        {
            return None;
        }
        let mut seen = 0usize;
        for node in self.processors.iter().flatten() {
            let reg = node.processor(board)?;
            let Some(index) = (0..count).find(|&i| board.affinity(i) == Some(reg)) else {
                // CPUs outside the explicitly requested prefix stay offline.
                continue;
            };
            if seen & (1 << index) != 0
                || !node.enabled()
                || node.kind? != b"cpu\0"
                || !includes(node.compatible?, model)
                || node.enable_method? != b"psci\0"
            {
                return None;
            }
            seen |= 1 << index;
        }
        (seen == (1 << count) - 1).then_some(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_an_unambiguous_prefix() {
        assert_eq!(requested(b""), Some(1));
        assert_eq!(requested(b"rdinit=/init keruba.cpus=4 other"), Some(4));
        assert_eq!(requested(b"keruba.cpus=2"), Some(2));
        assert_eq!(requested(b"keruba.cpus=8"), Some(8));
        assert_eq!(requested(b"keruba.cpus=1"), Some(1));
        for bad in [
            b"keruba.cpus=2 keruba.cpus=2".as_slice(),
            b"keruba.cpus=0",
            b"keruba.cpus=",
            b"keruba.cpus=3",
            b"keruba.cpus=5",
            b"keruba.cpus=9",
            b"keruba.cpus=4x",
        ] {
            assert!(requested(bad).is_none());
        }
    }

    #[test]
    fn affinities_are_board_specific() {
        for (i, id) in [0, 1, 0x100, 0x101, 0x200, 0x201, 0x300, 0x301]
            .into_iter()
            .enumerate()
        {
            assert_eq!(Board::Xavier.affinity(i), Some(id));
            assert_eq!(Board::Virt.affinity(i), Some(i));
        }
        for i in [8, usize::MAX] {
            assert_eq!(Board::Xavier.affinity(i), None);
            assert_eq!(Board::Virt.affinity(i), None);
        }
    }
}
