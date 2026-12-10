# 0001: A capability core in one privileged address space

**Accepted for the initial slices.** The authoritative interfaces are defined
in [architecture](../architecture.md) and [foundational contracts](../contracts.md).

## Decision

Use ordinary calls in one privileged address space. Bind calls to an authentic
execution context and pass scoped capabilities explicitly. A protection domain
identifies an authority principal; an address space controls translation; an
execution context holds the continuation and its bindings. None is authority to
act for the others. The Linux personality translates Linux-visible policy into
these mechanisms without defining their object model.

Begin with a serialized gate and explicit records for effects that outlive a
call. Revocation fences new admissions; completed retirement, not the fence,
permits reuse. Bootstrap and the M1 emergency panic path are narrow trusted
exceptions, not runtime service APIs.

## Why and tradeoffs

Mandatory IPC between kernel components would impose crossings and transport
contracts before the first workload needs them. Importing Linux's internal
process and resource model into the core would make the Linux personality
mandatory. This decision avoids both costs. It does not isolate arbitrary
native privileged code: such code can bypass software boundaries. Crate and
unsafe-code restrictions make the trusted surface easier to audit; they do not
turn it into a hardware sandbox.

Revisit the relevant contracts before enabling SMP, DMA, hostile userspace, or
in-kernel bytecode. Each needs its own composition argument and separately
recorded platform assumptions. The M1 serial smoke test does not discharge any
of those obligations.
