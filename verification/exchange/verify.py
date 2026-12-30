#!/usr/bin/env python3
"""Verify ownership transfer in the SMP exchange and exercise the raw adapter."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from smp_checks import verify

SOURCE = Path("kernel/linux/src/exchange.rs")
PROOF = Path("verification/exchange/proof.rs")
MUTATIONS = (
    (SOURCE, "claim a held cell", "self.acquire_if(expected)", "self.acquire_if(HELD)"),
    (SOURCE, "post over a response", "self.claim(EMPTY)", "self.claim(RESPONSE)"),
    (SOURCE, "begin a response", "self.claim(REQUEST)", "self.claim(RESPONSE)"),
    (SOURCE, "collect an empty slot", "self.claim(RESPONSE)", "self.claim(EMPTY)"),
    (SOURCE, "publish without writing", "permit.put(value);\n                    permit.publish(REQUEST);",
     "permit.publish(REQUEST);"),
    (SOURCE, "skip the worker", "permit.publish(REQUEST)", "permit.publish(RESPONSE)"),
    (SOURCE, "repeat a request", "permit.publish(RESPONSE)", "permit.publish(REQUEST)"),
    (SOURCE, "reissue a consumed response", "permit.publish(EMPTY)", "permit.publish(REQUEST)"),
    (SOURCE, "take twice", "Some(Work { permit, value })", "Some(Work { value: permit.take(), permit })"),
    (PROOF, "start with imaginary data", "Ghost(cell.id()), EMPTY,", "Ghost(cell.id()), REQUEST,"),
    (PROOF, "leave the permission available on claim", "compare_exchange(expected, HELD)",
     "compare_exchange(expected, expected)"),
    (PROOF, "claim after failed compare", "if result.is_ok() {", "if result.is_err() {"),
    (PROOF, "release permission while held", "=> store(next)", "=> store(HELD)"),
)


if __name__ == "__main__":
    verify(SOURCE, PROOF, MUTATIONS, "memory::platform::exchange::tests::", 3)
