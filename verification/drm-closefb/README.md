# The selected DRM framebuffer after CLOSEFB

The primary DRM file can close the framebuffer ID while the CRTC continues to display its backing. Each registered framebuffer holds one VFS reference, including when two IDs share the same backing node. [Buffer table](../../kernel/linux/src/drm/buffers.rs) · [Selection and ioctl dispatch](../../kernel/linux/src/drm.rs)

The [proof](proof.rs.in) checks the executable operations on all eight public slots. It assumes distinct registered framebuffer IDs and serialized access to one table. The proof uses the Xavier node type with its inode index and nonzero generation. It checks the following transitions.

- Closing the selected ID transfers its complete descriptor from the public slot to the retained slot without calling release. Public lookup then returns ENOENT, and active lookup returns the original descriptor. Other registrations remain intact, including aliases of the backing node.
- Repeating the close returns ENOENT. If a different descriptor is already retained, a selected close returns EBUSY and preserves both obligations. Closing an unselected ID calls release on its backing and clears its public slot only on success.
- Keeping the same selection leaves the retained slot alone. Changing selection calls release once if the slot holds a descriptor. An error preserves both the selection and its release obligation. Success clears the slot and publishes the new selection. Cleanup on an empty slot makes no call.
- A checked sequence runs the primary CLOSEFB dispatch expression, verifies both lookups, exercises a failed deselection followed by success, and calls cleanup again. The trace records exactly one failed and one successful release on the original backing.

The runner extracts the production declarations, method signatures and bodies. The verifier records each call to a fallible VFS model with its node and result. It projects the two device fields used by the selection method. The native tests also exercise the real VFS and the full dispatcher.

Registration pins the inode before publishing the ID. For a regular memfd, the real release can return ENOENT for a stale node or EINVAL for a zero reference count. Both checks precede the decrement. A valid pin in its originating VFS excludes those errors. The native failure test uses a separate empty VFS, then retries against the owning VFS. The proof covers preservation of the reference and retry at the primitive and selection boundaries. It assumes that a successful VFS call consumes one pin and a failed call consumes none. Final OFD teardown, allocation, ID issuance, scheduling of a retry, scanout hardware and display timing are outside the proof. [VFS reference operations](../../kernel/linux/src/vfs.rs) · [Final file-description release](../../kernel/linux/src/fd.rs)

Run with the [pinned toolchain](../../docs/verification.md) from the repository root.

```sh
python3 -B verification/drm-closefb/verify.py
```

The focused run checks 24 Verus obligations with `--no-cheating`, rejects ten mutated implementations and runs four native DRM tests.
