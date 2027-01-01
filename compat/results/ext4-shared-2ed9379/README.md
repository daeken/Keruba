# Shared ext4 files across a kernel handoff

At `2ed9379`, Linux 6.12.121 and Keruba each wrote a 12,325-byte file
and let the other kernel check it. Each writer started on a copy of a
fresh 16 MiB journaled ext4 image. Each reader booted its own copy of
the writer's disk after unmount and power down. Both directions ran at
one and four CPUs in QEMU on the same x86-64 host.

| Workload | Arm TCG | x86-64 KVM |
| --- | ---: | ---: |
| Original mapping, fork, file growth, sendfile and unlink probe | 8/8 boots | 8/8 boots |
| Same checks plus 513 hard links with 255-byte names | 8/8 boots | 8/8 boots |

Every saved disk passed a separate `e2fsck -fn` after shutdown and
again during review. The [expanded probe](../../ubuntu/shared_disk.c)
reads every byte, checks EOF and opens each of the 513 names. They must
all refer to the same inode as the original, with 514 links in total.
These are initramfs probes against a data disk using the network-enabled
large-root kernel. No Ubuntu services ran in the guests.

## What failed first

On both architectures the original writer stopped in
`Vfs::write_directory` during the sendfile, close and unlink stage at
`d05b126`, `80cf0d9` and `761deca`. The first revision predates the
change to shared file backing. Each faulting address was in the page
immediately below the kernel stack. The [six original consoles](initial)
and symbol addresses in the [manifest](manifest.json) retain the
failures. QEMU returned zero for all six, so checking its exit status
alone would have missed them.

Directory writeback now encodes one block at a time into a staged
transaction. The first two rows of evidence use the original probe
(v1) and its expanded successor (v2), respectively. An additional v1
Arm attempt stopped in review after Linux printed its ext4 mount
message in the middle of a stage marker. Its transcript is saved
under `rejected-serial`. A fresh run used the same probe. Version 2
prints the mount and unmount markers after those calls return.

## Recheck the evidence

```sh
python3 -B -m unittest compat.ubuntu.test_shared_archive compat.ubuntu.test_shared_disk
```

The [compressed captures](consoles.json.gz) contain the serial output,
portable launch arguments, exit status, stderr length and filesystem
check output. The Linux build identity is redacted. Both original and
published serial digests are recorded. The manifest binds the probes,
kernels and launchers by SHA-256, including the x86-64 QEMU wrapper.
The offline tests recheck the arguments, CPU and shutdown markers,
handoff hashes and saved filesystem reports. They also require all
seven rejected captures to fail validation.

The disk images and executable inputs stay outside Git. To rerun the
boots or check retained images with e2fsck, use the
[handoff instructions](../../ubuntu/README.md#hand-off-a-file-with-shared-ext4-mappings).
