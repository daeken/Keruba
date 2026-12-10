# The declared-profile witness in this directory

`primary-sb-v5.bin` is 512 bytes: the primary XFS v5 superblock sector for the declared profile
`PROFILE` in `../src/lib.rs`.

## What it is

A deterministic, byte-exact encoding of that declared profile, written field by field by
`generate.py` from the documented on-disk layout (see `../../docs/xfs-geometry.md` for the field
table and citations). The encoder and the decoder are separate implementations in separate
languages: the generator is Python, the decoder is the Rust crate, and the Rust tests decode the
checked-in bytes rather than re-encoding them. That catches offset drift, endianness mistakes, and
checksum-convention mistakes on one side.

## What it is not

- **Not an `mkfs.xfs` artifact.** No `xfsprogs` (or formatter of any kind) is installed on the host
  where this was produced, and no package was installed, pulled or fetched over the network to get
  one. Nothing here is a measurement of a real formatter's output.
- Not a mounted or mountable filesystem: it is one sector of metadata with no allocation groups,
  btrees, inodes, directory or log behind it.
- Not evidence that the Linux kernel would accept these bytes. The decoder's rules are derived from
  the pinned format description, not from a kernel run.
- Not evidence of CRC correctness at the format level. It establishes that the Python and Rust
  CRC-32C implementations agree with each other and with the stated convention, and the tests pin
  the published CRC-32C check value for `123456789`.

Counters (`sb_icount`, `sb_ifree`, `sb_fdblocks`, `sb_frextents`) and the sequence number
(`sb_lsn`) are deliberately zero. This slice does not interpret or check them, so filling them with
invented numbers would add false precision. A real witness carries live counters and must not be
compared on those fields.

## Reproduce

```sh
python3 crates/xfs-geometry/fixture/generate.py /tmp/primary-sb-v5.bin
shasum -a 256 /tmp/primary-sb-v5.bin   # e028cd9cc89db79026153f86b367bcfbd10aae51d337991c6562acf76174be1d
```

`crates/xfs-geometry/check.sh` regenerates the bytes into a temporary directory and fails if they
differ from the checked-in file, so a changed generator cannot silently disagree with the tests.

## Closing the real-fixture gap

When an environment that already has `xfsprogs` is available (no network needed):

```sh
# In external scratch space, not in the repository.
truncate -s 512M /tmp/profile.img
mkfs.xfs -f -b size=4096 -s size=512 -i size=512,sparse=1 -d agcount=4,size=512m \
         -l size=10m -n ftype=1 -L keruba-geo \
         -m crc=1,finobt=1,reflink=1,uuid=8f3a1c2b-4d5e-6f70-8192-a3b4c5d6e7f8 /tmp/profile.img
dd if=/tmp/profile.img of=/tmp/primary-sb-v5.mkfs.bin bs=512 count=1
```

Then decode those 512 bytes with `ChecksumDemand::Demanded` and record: the `mkfs.xfs` version, the
command line, the sector's SHA-256, which fields `Decoded::conforms_to` accepted, and — as
record-only values — the internal log's encoded start (`sb_logstart` as `(agno, agbno)`) and the
root inode number. Note that `sb_logstart` is an encoded filesystem block, not a linear device
block: group `agno` starts at linear block `agno * sb_agblocks`. Any difference from this declared
profile is a correction to the profile, not a decoder failure, and must be recorded as such.
`Decoded::matches_witness` is the strict comparison against the synthetic witness and will differ
whenever the formatter places either value elsewhere. Until that run exists, the profile's declared
values (notably `sb_versionnum`'s legacy bits, `sb_inoalignmt`, `sb_spino_align`, the log size and
placement, and the root inode number) are declarations, not measurements.
