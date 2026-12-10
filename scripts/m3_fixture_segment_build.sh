#!/usr/bin/env bash
#
# Keruba M3 fixture segment: link the frozen fixture into one offline read-only
# ELF load and check the byte binding.
#
#   bash scripts/m3_fixture_segment_build.sh /path/to/frozen/fixture
#
# This is an OFFLINE PACKAGING CHECK. It does not build a kernel image, does not
# touch kernel/linker.ld, does not start QEMU and takes no runtime evidence. The
# image it produces has no code, no entry path and no callers; it is a carrier
# for one exact sequence of bytes and nothing else.
#
# What it establishes is exactly one thing: the frozen input's 400 bytes are the
# whole file extent of a single read-only, non-writable, non-executable PT_LOAD,
# reached through exactly one section into a destination nothing else claims,
# with no other section or segment able to claim those bytes in the file or at
# that destination. scripts/m3_fixture_segment_check.py decides that
# independently of this script: it re-opens the fixture path itself, holds its
# own pinned size and digest, and parses the ELF without any help from here.
#
# The fixture argument is read exactly once, bounded at 401 bytes, and those
# bytes - not a path, not a digest supplied by the caller - are what the
# assembler embeds. Nothing in this tree contains a copy of the fixture bytes.
#
# Exit codes
#   0  the image was linked and the binding holds, and every negative control was
#      refused for the reason it was built to fail for
#   1  the build or a check failed
#   3  the environment is unusable, or the named fixture is not a readable
#      regular file (pinned rustc, clang, rust-lld and python3 are required)
#   4  this script was called wrongly (it takes exactly one argument)

set -euo pipefail

if [ "$#" -ne 1 ]; then
    echo "usage: scripts/m3_fixture_segment_build.sh /path/to/frozen/fixture" >&2
    exit 4
fi

# Anchor a relative argument at the physical caller cwd before changing
# directory, without normalizing its components.
case "$1" in
    /*) fixture="$1" ;;
    *) fixture="$(pwd -P)/$1" ;;
esac

cd "$(dirname "$0")/.."
repo="$(pwd -P)"

fail() {
    echo "m3-fixture-segment-build: $*" >&2
    exit 1
}

# --- pinned host tools ------------------------------------------------------
pinned_rustc='rustc 1.100.1 '
if ! version=$(rustc --version 2>/dev/null); then
    echo "m3-fixture-segment-build: no rustc on PATH" >&2
    exit 3
fi
case "$version" in
    "$pinned_rustc"*) ;;
    *)
        echo "m3-fixture-segment-build: rustc is not pinned 1.100.1: $version" >&2
        exit 3
        ;;
esac

# The assembler is the host clang: rustc does not assemble a .s file for this
# target and the pinned rustlib bin directory ships no clang and no llvm-mc.
# Require it to know AArch64 rather than discovering that at assembly time.
if ! clang_path=$(command -v clang); then
    echo "m3-fixture-segment-build: no clang on PATH" >&2
    exit 3
fi
clang_version=$(clang --version | head -n 1)
if ! clang -print-targets 2>/dev/null | grep -Eq '^[[:space:]]+aarch64[[:space:]]'; then
    echo "m3-fixture-segment-build: clang at $clang_path has no AArch64 target" >&2
    exit 3
fi

# The linker and the object readers come from the pinned rustc toolchain, not
# from PATH, so a different LLVM cannot quietly change the evidence.
toolbin="$(dirname "$(rustc --print target-libdir)")/bin"
for tool in rust-lld llvm-readobj llvm-objdump; do
    if [ ! -x "$toolbin/$tool" ]; then
        echo "m3-fixture-segment-build: pinned $tool missing at $toolbin" >&2
        exit 3
    fi
done
lld="$toolbin/rust-lld"

if ! python3 --version >/dev/null 2>&1; then
    echo "m3-fixture-segment-build: no python3 on PATH" >&2
    exit 3
fi

segment_s="$repo/scripts/m3-fixture-segment/segment.s"
segment_ld="$repo/scripts/m3-fixture-segment/segment.ld"
checker="$repo/scripts/m3_fixture_segment_check.py"
for file in "$segment_s" "$segment_ld" "$checker"; do
    [ -f "$file" ] || fail "missing $file"
done

# One fresh scratch directory of our own under target/, removed on exit. Only
# that directory is ever deleted; nothing else under target/ is touched.
mkdir -p target
scratch=
cleanup() {
    if [ -n "$scratch" ] && [ -d "$scratch" ]; then
        rm -rf -- "$scratch"
    fi
    if [ -n "$scratch" ] && [ -e "$scratch" ]; then
        echo "m3-fixture-segment-build: could not remove $scratch" >&2
    fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
# Absolute, because the assembler and linker are run with their working
# directory set to it and their output paths must not be read relative to that.
scratch="$(pwd -P)/$(mktemp -d target/m3-fixture-segment.XXXXXX)"

sha256_of() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d' ' -f1
    else
        sha256sum "$1" | cut -d' ' -f1
    fi
}

# --- scratch-only mutation helper for the negative controls ----------------
# It exists only inside the scratch directory and is removed with it: mutating
# the candidate is part of this evidence run, not a tool this tree offers.
cat > "$scratch/patch.py" <<'PATCH'
import hashlib
import struct
import sys

EH = struct.Struct("<16sHHIQQQIHHHHHH")
PH = struct.Struct("<IIQQQQQQ")
SH = struct.Struct("<IIQQQQIIQQ")
NAMES = (
    "ident", "type", "machine", "version", "entry", "phoff", "shoff", "flags",
    "ehsize", "phentsize", "phnum", "shentsize", "shnum", "shstrndx",
)
# Field offsets inside one program header, and the two file-header fields this
# helper reads: e_phnum at 56 and e_entry at 24.
P_FLAGS = 4
P_OFFSET = 8
P_VADDR = 16
P_FILESZ = 32
P_MEMSZ = 40
P_ALIGN = 48
E_ENTRY = 24
E_PHNUM = 56
# Field offsets inside one section header.
S_TYPE = 4
S_FLAGS = 8
S_ADDR = 16
S_OFFSET = 24
S_SIZE = 32


def load(path):
    with open(path, "rb") as handle:
        return bytearray(handle.read())


def store(path, blob):
    with open(path, "wb") as handle:
        handle.write(bytes(blob))


def header(blob):
    return dict(zip(NAMES, EH.unpack_from(blob, 0)))


def sections(blob):
    head = header(blob)
    entries = [
        SH.unpack_from(blob, head["shoff"] + index * SH.size)
        for index in range(head["shnum"])
    ]
    table = entries[head["shstrndx"]]
    strings = bytes(blob[table[4]:table[4] + table[5]])
    result = []
    for index, values in enumerate(entries):
        start = values[0]
        end = strings.find(b"\x00", start)
        result.append((strings[start:end].decode("ascii", "replace"), index, values))
    return head, result


def find_section(blob, name):
    head, entries = sections(blob)
    for entry in entries:
        if entry[0] == name:
            return head, entry
    raise SystemExit("mutation: no section named %s" % name)


def find_load(blob):
    head = header(blob)
    for index in range(head["phnum"]):
        offset = head["phoff"] + index * PH.size
        if struct.unpack_from("<I", blob, offset)[0] == 1:
            return head, index
    raise SystemExit("mutation: no PT_LOAD segment")


def main(argv):
    if not argv:
        raise SystemExit("mutation: no command")
    command = argv[0]

    if command == "flip-byte":
        path = argv[1]
        index = int(argv[2], 0)
        blob = load(path)
        if not 0 <= index < len(blob):
            raise SystemExit("mutation: byte 0x%x is outside the file" % index)
        previous = blob[index]
        changed = previous ^ 0xFF
        if changed == previous:
            raise SystemExit("mutation: flipping byte 0x%x changed nothing" % index)
        blob[index] = changed
        store(path, blob)
        print("flip-byte: byte 0x%x 0x%02x -> 0x%02x" % (index, previous, changed))
        return 0

    if command == "section-digest":
        blob = load(argv[1])
        _, entry = find_section(blob, ".m3_fixture")
        values = entry[2]
        data = bytes(blob[values[4]:values[4] + values[5]])
        print(".m3_fixture at 0x%x size 0x%x sha256 %s"
              % (values[4], values[5], hashlib.sha256(data).hexdigest()))
        return 0

    if command == "set-filesz":
        blob = load(argv[1])
        head, index = find_load(blob)
        base = head["phoff"] + index * PH.size
        struct.pack_into("<Q", blob, base + P_FILESZ, int(argv[3], 0))
        store(argv[2], blob)
        print("set-filesz: program header %d p_filesz -> 0x%x" % (index, int(argv[3], 0)))
        return 0

    if command == "set-flags":
        blob = load(argv[1])
        head, index = find_load(blob)
        base = head["phoff"] + index * PH.size
        struct.pack_into("<I", blob, base + P_FLAGS, int(argv[3], 0))
        store(argv[2], blob)
        print("set-flags: program header %d p_flags -> 0x%x" % (index, int(argv[3], 0)))
        return 0

    if command == "set-entry":
        blob = load(argv[1])
        struct.pack_into("<Q", blob, E_ENTRY, int(argv[3], 0))
        store(argv[2], blob)
        print("set-entry: e_entry -> 0x%x" % int(argv[3], 0))
        return 0

    if command == "slide-section":
        blob = load(argv[1])
        where = int(argv[3], 0)
        head, entry = find_section(blob, ".m3_fixture")
        values = entry[2]
        start, size = values[4], values[5]
        data = bytes(blob[start:start + size])
        if where + size > len(blob):
            raise SystemExit("mutation: the slide destination runs past the file")
        if where < start + size and start < where + size:
            raise SystemExit("mutation: the slide destination overlaps the original bytes")
        blob[where:where + size] = data
        struct.pack_into("<Q", blob, head["shoff"] + entry[1] * SH.size + S_OFFSET, where)
        store(argv[2], blob)
        print("slide-section: .m3_fixture 0x%x -> 0x%x, bytes copied" % (start, where))
        return 0

    if command == "retype-section":
        blob = load(argv[1])
        head, entry = find_section(blob, argv[3])
        base = head["shoff"] + entry[1] * SH.size
        struct.pack_into("<I", blob, base + S_TYPE, int(argv[4], 0))
        struct.pack_into("<Q", blob, base + S_OFFSET, int(argv[5], 0))
        struct.pack_into("<Q", blob, base + S_SIZE, int(argv[6], 0))
        store(argv[2], blob)
        print("retype-section: %s type -> %s offset -> 0x%x size -> 0x%x"
              % (argv[3], argv[4], int(argv[5], 0), int(argv[6], 0)))
        return 0

    if command == "set-section-flags":
        blob = load(argv[1])
        head, entry = find_section(blob, argv[3])
        base = head["shoff"] + entry[1] * SH.size
        struct.pack_into("<Q", blob, base + S_FLAGS, int(argv[4], 0))
        store(argv[2], blob)
        print("set-section-flags: %s sh_flags -> 0x%x" % (argv[3], int(argv[4], 0)))
        return 0

    if command == "set-section-addr":
        blob = load(argv[1])
        head, entry = find_section(blob, argv[3])
        base = head["shoff"] + entry[1] * SH.size
        struct.pack_into("<Q", blob, base + S_ADDR, int(argv[4], 0))
        store(argv[2], blob)
        print("set-section-addr: %s sh_addr -> 0x%x" % (argv[3], int(argv[4], 0)))
        return 0

    if command == "add-phdr":
        blob = load(argv[1])
        head = header(blob)
        where = head["phoff"] + head["phnum"] * PH.size
        if where + PH.size > min(head["shoff"], 0x1000):
            raise SystemExit("mutation: no room for another program header")
        p_type = int(argv[3], 0)
        p_offset = int(argv[4], 0)
        p_filesz = int(argv[5], 0)
        p_vaddr = int(argv[6], 0)
        p_memsz = int(argv[7], 0)
        struct.pack_into(
            "<IIQQQQQQ", blob, where,
            p_type, 0x4, p_offset, p_vaddr, p_vaddr, p_filesz, p_memsz, 0x1,
        )
        struct.pack_into("<H", blob, E_PHNUM, head["phnum"] + 1)
        store(argv[2], blob)
        print("add-phdr: program header %d type 0x%x file 0x%x..0x%x destination "
              "0x%x..0x%x" % (head["phnum"], p_type, p_offset, p_offset + p_filesz,
                              p_vaddr, p_vaddr + p_memsz))
        return 0

    raise SystemExit("mutation: unknown command %r" % command)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
PATCH
# --- read the frozen input once, bounded ------------------------------------
# The digest is pinned here as well as in the checker. The checker's copy is the
# authority, because the checker re-opens the path itself; this one only fails
# before an image is built from bytes that are already known to be wrong.
frozen_size=400
frozen_sha256=cd0543b5fcd847bbcb43e55d06c679898c3003b40b05d7680f28418ca677ca34

if [ ! -f "$fixture" ]; then
    echo "m3-fixture-segment-build: the fixture $fixture is not a regular file" >&2
    exit 3
fi

# The pre-test above only says the path names a regular file. Opening it can
# still be refused (mode, ACL, sandbox), and that refusal is unusable input, not
# a failed check: the open is guarded so that it reports 3 instead of letting the
# shell's own redirection error end the script with 1.
bin="$scratch/keruba-m3-fixture.bin"
if ! { exec 3<"$fixture"; } 2>/dev/null; then
    echo "m3-fixture-segment-build: cannot read the fixture $fixture" >&2
    exit 3
fi
head -c $((frozen_size + 1)) <&3 > "$bin" || fail "cannot read the fixture $fixture"
exec 3<&-
read_bytes=$(wc -c < "$bin" | tr -d ' ')
[ "$read_bytes" = "$frozen_size" ] ||
    fail "read $read_bytes bytes from the fixture, expected exactly $frozen_size and EOF"
read_sha256=$(sha256_of "$bin")
[ "$read_sha256" = "$frozen_sha256" ] ||
    fail "the fixture is not the frozen one: sha256 $read_sha256"

# --- assemble and link a private image from those exact bytes ---------------
# The `.incbin` operand in the source is a bare file name, so the assembler is
# run with its working directory set to the directory that holds the bytes just
# read back. There is no path in the source that could pick up another file.
build_image() {
    local dir=$1 out=$2
    ( cd "$dir" && clang --target=aarch64-none-elf -c "$segment_s" -o one.o )
    ( cd "$dir" && clang --target=aarch64-none-elf -c "$segment_s" -o two.o )
    cmp -s "$dir/one.o" "$dir/two.o" ||
        fail "two assemblies of $segment_s differ; the object is not reproducible here"
    ( cd "$dir" &&
        "$lld" -flavor gnu -T "$segment_ld" -static -e 0 -z max-page-size=4096 \
            --build-id=none -o "$out" one.o )
    ( cd "$dir" &&
        "$lld" -flavor gnu -T "$segment_ld" -static -e 0 -z max-page-size=4096 \
            --build-id=none -o "$out.repeat" one.o )
    cmp -s "$out" "$out.repeat" ||
        fail "two links of one.o differ; the image is not reproducible here"
    rm -f -- "$out.repeat" "$dir/one.o" "$dir/two.o"
}

image="$scratch/m3-fixture-segment.elf"
build_image "$scratch" "$image"

image_bytes=$(wc -c < "$image" | tr -d ' ')
image_sha256=$(sha256_of "$image")

# --- the independent check on the real artifact -----------------------------
# The checker is given the fixture path, not the bytes above, so its agreement
# is a second independent read of the frozen input.
echo "m3-fixture-segment-build: $version"
echo "m3-fixture-segment-build: $clang_version at $clang_path"
echo "m3-fixture-segment-build: pinned rust-lld $lld"
echo "m3-fixture-segment-build: fixture $fixture $read_bytes bytes sha256 $read_sha256"
echo "m3-fixture-segment-build: source $(basename "$segment_s") $(wc -c < "$segment_s" | tr -d ' ') bytes sha256 $(sha256_of "$segment_s")"
echo "m3-fixture-segment-build: script $(basename "$segment_ld") $(wc -c < "$segment_ld" | tr -d ' ') bytes sha256 $(sha256_of "$segment_ld")"
echo "m3-fixture-segment-build: checker $(basename "$checker") sha256 $(sha256_of "$checker")"
echo "m3-fixture-segment-build: image $image_bytes bytes sha256 $image_sha256 (two links byte-identical)"
echo "m3-fixture-segment-build: check"
python3 "$checker" --fixture "$fixture" --elf "$image"

# --- negative controls, all confined to the scratch directory ---------------
# Each negative is a real image built from the same source, mutated so that one
# rule must fire. expect_refusal pins which rule, so a refusal for an unrelated
# reason does not count as evidence.
expect_refusal() {
    local label=$1 want=$2 reject=$3
    shift 3
    local out status
    set +e
    out=$(python3 "$checker" "$@" 2>&1)
    status=$?
    set -e
    [ "$status" -eq 1 ] ||
        fail "negative '$label' exited $status, expected a refusal (1): $out"
    case "$out" in
        *"$want"*) ;;
        *) fail "negative '$label' was refused for the wrong reason: $out" ;;
    esac
    if [ -n "$reject" ]; then
        case "$out" in
            *"$reject"*)
                fail "negative '$label' was refused on content rather than on the binding it was built to break: $out"
                ;;
        esac
    fi
    echo "m3-fixture-segment-build: negative $label refused: ${out#m3-fixture-segment: refused: }"
}

content_reason='do not have the frozen fixture digest'

# (a) One fixture byte changes at 0x18f. That byte is past the fixture's own
#     program region [0, 0xbb) - the file extent of the PT_LOAD the fixture
#     declares for itself - but inside the 400 bytes this carrier loads. So bytes
#     [0, 0xbb) stay byte-identical while the full 400-byte digest no longer
#     matches: a check that compared only the fixture's program region, which is
#     the region the fixture itself carries, would pass here.
neg_digest="$scratch/negative-digest"
mkdir -p "$neg_digest"
cp "$bin" "$neg_digest/keruba-m3-fixture.bin"
python3 "$scratch/patch.py" flip-byte "$neg_digest/keruba-m3-fixture.bin" 0x18f ||
    fail "could not flip the fixture byte at 0x18f"
if cmp -s "$bin" "$neg_digest/keruba-m3-fixture.bin"; then
    fail "the mutated fixture is identical to the frozen one; the negative proves nothing"
fi
head -c $((0xbb)) "$bin" > "$scratch/prefix.bin"
head -c $((0xbb)) "$neg_digest/keruba-m3-fixture.bin" > "$scratch/prefix-mutated.bin"
cmp -s "$scratch/prefix.bin" "$scratch/prefix-mutated.bin" ||
    fail "the negative changed a byte inside the fixture's own program region [0, 0xbb)"
neg_digest_sha256=$(sha256_of "$neg_digest/keruba-m3-fixture.bin")
echo "m3-fixture-segment-build: negative digest keeps the fixture's own [0,0xbb) program region but is sha256 $neg_digest_sha256"
build_image "$neg_digest" "$neg_digest/image.elf"
expect_refusal digest 'the input is not the frozen fixture' '' \
    --fixture "$neg_digest/keruba-m3-fixture.bin" --elf "$neg_digest/image.elf"

# (b) The named section keeps the frozen bytes while the load stops being what it
#     must be. Each of these is shown to still hash to the frozen digest at
#     sh_offset, so no pass here can come from section contents.
binding_negative() {
    local label=$1 want=$2 out_elf=$3
    local digest
    digest=$(python3 "$scratch/patch.py" section-digest "$out_elf") ||
        fail "cannot read the section digest of the '$label' negative"
    [ "${digest##* }" = "$frozen_sha256" ] ||
        fail "the '$label' negative no longer carries the frozen bytes in its section: $digest"
    echo "m3-fixture-segment-build: negative $label section bytes unchanged: $digest"
    expect_refusal "$label" "$want" "$content_reason" \
        --fixture "$fixture" --elf "$out_elf"
}

# (b1) The section still holds the frozen bytes, but the load stops declaring
#      them as its file extent. Both facts are pinned, and the pinned load size
#      is what fires first; the point of the control is that the section's own
#      contents are not enough.
python3 "$scratch/patch.py" set-filesz "$image" "$scratch/neg-filesz.elf" 0x100
binding_negative load-size "the fixture load has file size 0x100, expected 0x190" "$scratch/neg-filesz.elf"

# (b2) The section keeps its bytes and moves to a file offset before the load.
python3 "$scratch/patch.py" slide-section "$image" "$scratch/neg-slide.elf" 0x800
binding_negative section-slide "before the fixture load's file extent" "$scratch/neg-slide.elf"

# (b3) The load becomes writable.
python3 "$scratch/patch.py" set-flags "$image" "$scratch/neg-writable.elf" 0x6
binding_negative writable "the fixture load is writable" "$scratch/neg-writable.elf"

# (b4) The load becomes executable.
python3 "$scratch/patch.py" set-flags "$image" "$scratch/neg-executable.elf" 0x5
binding_negative executable "is executable" "$scratch/neg-executable.elf"

# (b5) A second, file-backed section claims bytes inside the bound span.
python3 "$scratch/patch.py" retype-section "$image" "$scratch/neg-section.elf" \
    .m3_fixture_page 1 0x1000 0x10
binding_negative second-section "also occupies the fixture load's file extent" "$scratch/neg-section.elf"

# (b6) A second segment claims a file extent inside the bound span.
python3 "$scratch/patch.py" add-phdr "$image" "$scratch/neg-phdr.elf" 4 0x1000 0x10 \
    0x410000 0x0
binding_negative second-phdr "which overlaps the bound span" "$scratch/neg-phdr.elf"

# (b7) The image grows an entry point.
python3 "$scratch/patch.py" set-entry "$image" "$scratch/neg-entry.elf" 0x410000
binding_negative entry-point "declares entry point 0x410000" "$scratch/neg-entry.elf"

# (b8) A second load segment appears beside the fixture load.
python3 "$scratch/patch.py" add-phdr "$image" "$scratch/neg-load.elf" 1 0x2000 0x10 \
    0x412000 0x10
binding_negative second-load "the image has 2 PT_LOAD segments, expected exactly 1" \
    "$scratch/neg-load.elf"

# (b9) The named section itself becomes writable.
python3 "$scratch/patch.py" set-section-flags "$image" "$scratch/neg-section-flags.elf" \
    .m3_fixture 0x3
binding_negative section-flags "expected SHF_ALLOC (0x2) only" "$scratch/neg-section-flags.elf"

# (b10) A second segment keeps an empty file extent but claims part of the
#        fixture's destination, which is how a load could replace the bytes
#        without touching the file extent at all.
python3 "$scratch/patch.py" add-phdr "$image" "$scratch/neg-dest-phdr.elf" 4 0x2000 0x0 \
    0x410000 0x10
binding_negative phdr-destination "overlaps the fixture's destination" \
    "$scratch/neg-dest-phdr.elf"

# (b11) The zero-fill page moves back over the fixture's destination, so a
#        runtime zero fill would erase bytes that the file still carries.
python3 "$scratch/patch.py" set-section-addr "$image" "$scratch/neg-dest-section.elf" \
    .m3_fixture_page 0x410100
binding_negative section-destination "overlaps the fixture's destination" \
    "$scratch/neg-dest-section.elf"

# (b12) The section keeps its bytes and its file offset, but its destination moves
#       by one byte, so the file offset and the destination no longer agree. The
#       projection rule, not the content rule, has to be what refuses this.
python3 "$scratch/patch.py" set-section-addr "$image" "$scratch/neg-project.elf" \
    .m3_fixture 0x410001
binding_negative projection "does not project into the load" "$scratch/neg-project.elf"

# (c) The content rule from its other side: the image's own section copy no
#     longer has the frozen digest, while the fixture named on the command line is
#     the untouched frozen one. The input pin cannot fire here, so the refusal has
#     to come from the rule on the artifact, which is otherwise only reached by
#     accident.
neg_content="$scratch/negative-content"
mkdir -p "$neg_content"
cp "$bin" "$neg_content/keruba-m3-fixture.bin"
python3 "$scratch/patch.py" flip-byte "$neg_content/keruba-m3-fixture.bin" 0x18f ||
    fail "could not flip the fixture byte for the image-content negative"
build_image "$neg_content" "$neg_content/image.elf"
content_digest=$(python3 "$scratch/patch.py" section-digest "$neg_content/image.elf") ||
    fail "cannot read the section digest of the 'image-content' negative"
[ "${content_digest##* }" != "$frozen_sha256" ] ||
    fail "the image-content negative still carries the frozen bytes: $content_digest"
echo "m3-fixture-segment-build: negative image-content section bytes differ: $content_digest"
expect_refusal image-content \
    "the .m3_fixture section's bytes do not have the frozen fixture digest" '' \
    --fixture "$fixture" --elf "$neg_content/image.elf"

# --- evidence ---------------------------------------------------------------
echo "m3-fixture-segment-build: the artifact is a scratch-only carrier and is removed"
echo "m3-fixture-segment-build: offline binding complete: one 400-byte read-only load at"
echo "m3-fixture-segment-build: 0x410000 from one section, fourteen negative controls refused."
echo "m3-fixture-segment-build: no boot, no VM, no mapping, no ownership claim and no proof."