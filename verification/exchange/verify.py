#!/usr/bin/env python3
"""Verify ownership and value transfer in the SMP exchange."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/exchange.rs")
PROOF = Path("verification/exchange/proof.rs")
MUTATIONS = (
    (SOURCE, "claim a held cell", "self.acquire_if(expected)", "self.acquire_if(HELD)"),
    (SOURCE, "post over a response", "self.claim(EMPTY)", "self.claim(RESPONSE)"),
    (SOURCE, "begin a response", "self.claim(REQUEST)", "self.claim(RESPONSE)"),
    (SOURCE, "collect an empty slot", "self.claim(RESPONSE)", "self.claim(EMPTY)"),
    (SOURCE, "publish without writing", "permit.put(value);\n                    permit.publish(REQUEST, publication);",
     "permit.publish(REQUEST, publication);"),
    (SOURCE, "skip the worker", "permit.publish(REQUEST, publication)", "permit.publish(RESPONSE, publication)"),
    (SOURCE, "repeat a request", "permit.publish(RESPONSE, publication)", "permit.publish(REQUEST, publication)"),
    (SOURCE, "reissue a consumed response", "permit.publish(EMPTY,", "permit.publish(REQUEST,"),
    (SOURCE, "take twice", "Some(Work { permit, value })", "Some(Work { value: permit.take(), permit })"),
    (SOURCE, "substitute the posted value",
     "let publication = $snapshot!(Some(value));\n                    permit.put(value);\n                    permit.publish(REQUEST,",
     "let publication = $snapshot!(Some(arbitrary::<T>()));\n                    permit.put(value);\n                    permit.publish(REQUEST,"),
    (SOURCE, "substitute the finished value",
     "let publication = $snapshot!(Some(value));\n                    permit.put(value);\n                    permit.publish(RESPONSE,",
     "let publication = $snapshot!(Some(arbitrary::<T>()));\n                    permit.put(value);\n                    permit.publish(RESPONSE,"),
    (SOURCE, "substitute the collected value", "permit.publish(EMPTY, $snapshot!(Some(value)))",
     "permit.publish(EMPTY, $snapshot!(Some(arbitrary::<T>())))"),
    (PROOF, "start with imaginary data", "Ghost(cell.id()), EMPTY,", "Ghost(cell.id()), REQUEST,"),
    (PROOF, "leave the permission available on claim", "compare_exchange(expected, HELD)",
     "compare_exchange(expected, expected)"),
    (PROOF, "claim after failed compare", "if result.is_ok() {", "if result.is_err() {"),
    (PROOF, "release permission while held", "=> store(next)", "=> store(HELD)"),
    (PROOF, "lose the published value at claim", "claimed = g.value;",
     "claimed = if g.value.is_some() { Some(arbitrary::<T>()) } else { None };"),
)


if __name__ == "__main__":
    verify(SOURCE, PROOF, MUTATIONS, "memory::platform::exchange::tests::", 3)
