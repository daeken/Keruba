# Arm bootstrap private frame descriptors

The Arm developer profile adds 27 contiguous 64 MiB banks at physical
`0x9000_0000..0xfc00_0000`. The [production codec](../../kernel/linux/src/arm_bootstrap_leaf.rs)
checks these bounds at compile time against the kernel layout.

The [proof input](proof.rs) expands the production supplemental arithmetic
and the production primary Arm leaf codec. It verifies that supplemental
indices 65,536 through 507,903 encode aligned words in the new banks. Every
accepted supplemental word round-trips with the same index and permission,
and each index and permission has a unique descriptor. Decode rejects malformed
words inside the supplemental physical span and delegates words outside it to
the [legacy codec](../retirement/README.md).

The proof concerns descriptor words. The loader's actual RAM, page-table
publication and withdrawal, cache maintenance, and frame lifetime are checked
or assumed at their own boundaries.

Run `python3 -B verification/arm-bootstrap/verify.py` with the pinned Verus
executable. No Verus cfg flags are needed. The gate verifies the linked source
under `--no-cheating`, expects rejection of three production mutations, enumerates
the native frame and permission geometry, and tests the Arm RAM and FDT checks.
