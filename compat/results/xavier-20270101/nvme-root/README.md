# Alpine boots from the Xavier’s NVMe drive

On January 1–2, 2027 (UTC), the AGX Xavier loaded Keruba from eMMC and
mounted a writable ext4 filesystem directly on the SSD. CBoot provided
no initrd. Both successful boots used the same kernel and the same
64 MiB filesystem inside a single preallocated extent. The host's outer
filesystem remained unmounted while Keruba owned the drive.

| CBoot selection (UTC) | Kernel | Result | Reads / writes / flushes |
| --- | --- | --- | --- |
| Jan 1 23:57:14 | `8f8a83d` | Refused the firmware memory map | No root mount |
| Jan 1 23:59:33 | `75355da` | Alpine 3.25.1 wrote a marker and saved an HTTP download | 2,619 / 1,110 / 27 |
| Jan 2 00:02:20 | `75355da` | Recovered the marker and sent the file back over TCP | 3,122 / 1,076 / 16 |

CBoot left a zero-length initrd range. The second revision accepts that
convention for an explicit Xavier disk boot. The Mac Studio compared all
2,097,289 returned bytes against the [deterministic payload](../../../xavier/root_peer.py).
Ubuntu independently checked both guard pages, the inner filesystem digest
and all five passes of `e2fsck -fn` after each clean shutdown. The second
run also left a hard link, a symbolic link, a mode-0640 copy and a file
with an 8 MiB hole and three bytes of data. Ubuntu checked those with
`debugfs`. The first exit image and second entry image match byte for byte.

The [transcript](transcript.txt) summarizes the captures. The [record](record.json)
pins their digests, the CBoot selection times, the filtered frame counts
and the ext4 images. Raw serial output, network addresses, packets and
disk images stay in private archives on both Macs.

Run `python3 -B compat/results/xavier-20270101/nvme-root/check.py` to
check the public record, the image chain and the test payloads. The
optional `--refusal-archive`, `--boot-archive` and `--persistence-archive`
arguments each take an unpacked capture directory. The checker then
compares the underlying files and reconstructs that part of the transcript.

The [window proof](../../../../verification/xavier-root-window/README.md)
covers the controller request bounds. These runs exercise clean shutdowns
on one SSD. They leave recovery after power loss, arbitrary partition
writes and eMMC writes untested. See the [board procedure](../../../../kernel/xavier/README.md#alpine-on-a-writable-nvme-extent)
for limits and precautions.
