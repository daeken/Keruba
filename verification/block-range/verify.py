#!/usr/bin/env python3
"""Verify the VirtIO block range operations shared with the disk driver."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/virtio_block_range.rs")
PROOF = Path("verification/block-range/proof.rs")
MUTATIONS = (
    (SOURCE, "accept unaligned whole spans", "len % SECTOR_SIZE != 0 || sector > capacity",
     "sector > capacity"),
    (SOURCE, "refuse an empty span at capacity", "|| sector > capacity", "|| sector >= capacity"),
    (SOURCE, "refuse an exact-fit span", "sectors > capacity - sector", "sectors >= capacity - sector"),
    (SOURCE, "check only half the sectors", "(len / SECTOR_SIZE) as u64", "(len / (2 * SECTOR_SIZE)) as u64"),
    (SOURCE, "allow an empty DMA transfer", "len != 0 && ", ""),
    (SOURCE, "allow a DMA transfer larger than the bounce buffer",
     " && len <= transfer_limit(server_read)", ""),
    (SOURCE, "use the Server read bound for all transfers",
     "if server_read { SERVER_READ_TRANSFER } else { MAX_TRANSFER }", "SERVER_READ_TRANSFER"),
    (SOURCE, "use a Server read bound larger than the bounce buffer",
     "SERVER_READ_TRANSFER: usize = 64 * 1024", "SERVER_READ_TRANSFER: usize = 128 * 1024"),
    (SOURCE, "fail to advance the chunk cursor", "next: chunk.end", "next: chunk.next"),
    (SOURCE, "forget the whole-transfer end", "end: range.end", "end: chunk.end"),
    (SOURCE, "decode the high capacity word at the wrong offset", "* 0x1_0000_0000", "* 0x1_0000"),
    (SOURCE, "allow unsupported sector sizes", " || sector_size != SECTOR_SIZE", ""),
    (SOURCE, "admit a zero-capacity device", "sectors == 0 || ", ""),
)

if __name__ == "__main__":
    verify(
        SOURCE, PROOF, MUTATIONS, "virtio::block::tests::", 7,
        profile=("--features", "image,disk", "--bin", "keruba-linux"),
    )
