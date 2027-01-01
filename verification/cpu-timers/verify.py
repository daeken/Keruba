#!/usr/bin/env python3
"""Verify the linked CPU timer arithmetic and run the hosted timer tests."""

from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify_both_abis

SOURCE = Path("kernel/linux/src/system/itimer_arithmetic.rs")
PROOF = Path("verification/cpu-timers/proof.rs")
MUTATIONS = (
    (SOURCE, "use a 1 ms tick for the 250 Hz profile", "NS_PER_SEC / 250", "NS_PER_SEC / 1000"),
    (SOURCE, "report remaining time for a disarmed timer",
     "if self.expires == 0 {\n                        0",
     "if self.expires == 0 {\n                        CPU_TICK"),
    (SOURCE, "report a due timer as disarmed",
     "// Due at the next accounting sample, still armed.\n                        CPU_TICK",
     "0"),
    (SOURCE, "report the absolute deadline as remaining time",
     "self.expires - now", "self.expires"),
    (SOURCE, "store an uncapped period",
     "interval.min(i64::MAX as u64)", "interval"),
    (SOURCE, "use an uncapped initial delay",
     "duration.min(i64::MAX as u64)", "duration"),
    (SOURCE, "arm a timer for a zero delay",
     "self.expires = if duration == 0", "self.expires = if false"),
    (SOURCE, "omit the initial tick",
     ".saturating_add(CPU_TICK)", ".saturating_add(0)"),
    (SOURCE, "wrap instead of saturating the initial deadline",
     "now.saturating_add(", "now.wrapping_add("),
    (SOURCE, "expire a disarmed timer",
     "if self.expires == 0 || self.expires > now", "if self.expires > now"),
    (SOURCE, "expire before the deadline",
     "if self.expires == 0 || self.expires > now", "if self.expires == 0"),
    (SOURCE, "skip expiration at the exact deadline",
     "self.expires > now", "self.expires >= now"),
    (SOURCE, "leave a one-shot timer armed",
     "self.expires = if self.interval == 0 {\n                        0",
     "self.expires = if self.interval == 0 {\n                        self.expires"),
    (SOURCE, "reschedule a periodic timer from the sample time",
     "self.expires.checked_add(self.interval)", "now.checked_add(self.interval)"),
    (SOURCE, "keep a periodic timer armed after overflow",
     ".unwrap_or(0)", ".unwrap_or(u64::MAX)"),
)

if __name__ == "__main__":
    verify_both_abis(SOURCE, PROOF, MUTATIONS, {
        "system::itimer::tests::": 2,
        "system::itimer::abi::": 2,
    })
