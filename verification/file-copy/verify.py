#!/usr/bin/env python3
"""Exercise the production table copy at both descriptor limits."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/fd/copy.rs")
PROOF = Path("verification/file-copy/proof.rs")

MUTATIONS = (
    ("omit the last descriptor", "cursor < MAX_FDS", "cursor + 1 < MAX_FDS"),
    ("trust a one-past-end index", "d.ofd >= MAX_OFD", "d.ofd > MAX_OFD"),
    ("misreport an out-of-range index", "if !count_entries(fds, &mut counts) {\n                    return Err(EBADF);",
     "if !count_entries(fds, &mut counts) {\n                    return Err(ENFILE);"),
    ("count a duplicate only once", "counts[d.ofd] += 1;", "counts[d.ofd] = 1;"),
    ("skip a close-on-exec entry", "counts[d.ofd] += 1;", "if !d.cloexec { counts[d.ofd] += 1; }"),
    ("validate only part of the pool", "checked < MAX_OFD", "checked + 1 < MAX_OFD"),
    ("keep changes on failure", "let extra = counts[checked];",
     "ofds[0] = None; let extra = counts[checked];"),
    ("resurrect an unowned description", "if current.refs == 0 {", "if false {"),
    ("misreport an absent description", "return Err(EBADF);\n                            };",
     "return Err(ENFILE);\n                            };"),
    ("reject the last safe increment", "current.refs > u32::MAX - extra", "current.refs >= u32::MAX - extra"),
    ("accept a reference overflow", "current.refs > u32::MAX - extra", "current.refs == u32::MAX"),
    ("misreport an overflow", "return Err(ENFILE);", "return Err(EBADF);"),
    ("skip the last open description", "i < MAX_OFD", "i + 1 < MAX_OFD"),
    ("acquire just one reference per description", ".refs += extra;", ".refs += 1;"),
    ("lose an unrelated description", ".refs += extra;\n                        }",
     ".refs += extra;\n                        } else { ofds[i] = None; }"),
    ("drop the copied entries", "entries: fds.entries,", "entries: [None; MAX_FDS],"),
    ("transfer a POSIX record-lock owner", "record_owner: None,", "record_owner: fds.record_owner,"),
    ("cancel a published table", "if copy.record_owner.is_some() {", "if false {"),
    ("accept a bad descriptor on cancellation", "if !count_entries(copy, &mut counts) {\n                    return false;",
     "if !count_entries(copy, &mut counts) {\n                    return true;"),
    ("skip a late cancellation check", "validated < MAX_OFD", "validated + 1 < MAX_OFD"),
    ("lose a reference on refusal", "let extra = counts[validated];",
     "ofds[0] = None; let extra = counts[validated];"),
    ("let cancellation take the last reference", "current.refs <= extra", "current.refs < extra"),
    ("reject cancellation with one remaining owner", "current.refs <= extra", "current.refs <= extra + 1"),
    ("only partially cancel", "released < MAX_OFD", "released + 1 < MAX_OFD"),
    ("return only one reference per description", ".refs -= extra;", ".refs -= 1;"),
    ("release an unrelated slot", ".refs -= extra;\n                        }",
     ".refs -= extra;\n                        } else { ofds[released] = None; }"),
    ("report a successful cancellation as a refusal", "released += 1;\n                    }\n                }\n                true",
     "released += 1;\n                    }\n                }\n                false"),
)

if __name__ == "__main__":
    changes = tuple((SOURCE, *mutation) for mutation in MUTATIONS)
    for cfg, features in ((None, "image"), ("server_root", "image,server-root")):
        verify(SOURCE, PROOF, changes, "fd::copy_tests::", 7, cfg=cfg,
               profile=("--features", features, "--lib"))
