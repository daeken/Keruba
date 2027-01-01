#!/usr/bin/env python3
"""Verify ownership and value transfer in the SMP exchange."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/exchange.rs")
PROOF = Path("verification/exchange/proof.rs")
CYCLE = Path("kernel/linux/src/worker_cycle.rs")
ADAPTER = Path("verification/exchange/cycle.rs")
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
    (PROOF, "lose the response phase in the receipt", "cell: self.slot.cell.id(), phase: next,",
     "cell: self.slot.cell.id(), phase: EMPTY,"),
    (PROOF, "substitute the receipt value", "value: if next == EMPTY { None } else { evidence@ },\n            })",
     "value: None,\n            })"),
    (CYCLE, "allow the dispatcher as a worker", "cpu == 0 || ", ""),
    (CYCLE, "allow an offline CPU index", "cpu >= CPUS", "cpu > CPUS"),
    (CYCLE, "enter on the wrong worker", " || p.ticket.cpu != cpu", ""),
    (CYCLE, "install the idle root as a user table", "p.table == idle || ", ""),
    (CYCLE, "start on a busy root", " || engine.current() != idle", ""),
    (CYCLE, "install another root", "engine.switch(p.table);", "engine.switch(idle);"),
    (CYCLE, "ignore the installed table", "if engine.current() != p.table", "if false"),
    (CYCLE, "skip timer arming", "engine.arm();", ""),
    (CYCLE, "skip entry", "let irq = engine.enter(&mut p.regs);", "let irq = false;"),
    (CYCLE, "acknowledge a synchronous call", "if irq {", "if !irq {"),
    (CYCLE, "skip the acknowledgement", "engine.acknowledge();", ""),
    (CYCLE, "withdraw with an armed timer", "engine.stop();", ""),
    (CYCLE, "keep the worker on user translations", "engine.switch(idle);", "engine.switch(p.table);"),
    (CYCLE, "accept a failed withdrawal", "if engine.current() != idle", "if false"),
    (CYCLE, "release before switching back", "engine.switch(idle);", "let _ = engine.now(); engine.switch(idle);"),
    (CYCLE, "discard the fresh registers", "let irq = engine.enter(&mut p.regs);",
     "let original = p.regs; let irq = engine.enter(&mut p.regs); p.regs = original;"),
    (CYCLE, "overwrite the ticket", "engine.reply(work);", "p.ticket.epoch = 0; engine.reply(work);"),
    (CYCLE, "return a different root", "engine.reply(work);", "p.table = idle; engine.reply(work);"),
    (CYCLE, "exchange the interval endpoints", "Slice { start, end, released, irq }",
     "Slice { start: end, end: start, released, irq }"),
    (CYCLE, "use the trap time for withdrawal", "Slice { start, end, released, irq }",
     "Slice { start, end, released: end, irq }"),
    (CYCLE, "invert the interrupt flag", "Slice { start, end, released, irq }",
     "Slice { start, end, released, irq: !irq }"),
    (CYCLE, "drop the worker reply", "engine.reply(work);", ""),
    (CYCLE, "report failure after publication", "engine.reply(work);\n                true",
     "engine.reply(work);\n                false"),
)


if __name__ == "__main__":
    verify(SOURCE, PROOF, MUTATIONS, "memory::platform::exchange::tests::", 7,
           extra_sources=(CYCLE, ADAPTER), extra_filters=("memory::platform::cycle_tests::",))
