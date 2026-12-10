//! Explicit real-image witness harness for the ext4 read slice.
//!
//! This binary receives exactly one image on standard input, with no path and no
//! digest, and checks literal expectations for the case named on the command
//! line (`1k` or `htree`). Custody and digest admission belong to `witness.py`,
//! which runs this harness only over a verified snapshot. The harness also
//! re-decodes a few root-inode fields itself, independently of the library, so
//! that the case really is the shape it claims to be.
//!
//! Nothing here is a kernel, a mount, or evidence of Linux behaviour.

use std::io::Read;
use std::process::ExitCode;

use m7_ext4_read::{Error, read_root_file};

/// Exactly the images `fixture.sh` produces, in bytes.
const LEN_1K: usize = 524_288;
const LEN_HTREE: usize = 1_048_576;

const HELLO: &[u8] = b"KERUBA-M7-EXT4\n";

fn main() -> ExitCode {
    let case = match std::env::args().nth(1).as_deref() {
        Some("1k") => Case::OneK,
        Some("htree") => Case::Htree,
        _ => {
            eprintln!("usage: ext4-witness <1k|htree> < image");
            return ExitCode::from(2);
        }
    };

    let expected_len = match case {
        Case::OneK => LEN_1K,
        Case::Htree => LEN_HTREE,
    };

    // Bound the read before allocating: one byte past the expected image is
    // already a refusal, so this never buffers an unbounded stream.
    let mut image = Vec::with_capacity(expected_len + 1);
    let mut limited = std::io::stdin().lock().take((expected_len + 1) as u64);
    if let Err(err) = limited.read_to_end(&mut image) {
        eprintln!("witness: cannot read image from stdin: {err}");
        return ExitCode::FAILURE;
    }
    if image.len() != expected_len {
        eprintln!(
            "witness: expected exactly {expected_len} bytes, read {}",
            image.len()
        );
        return ExitCode::FAILURE;
    }

    let result = match case {
        Case::OneK => one_k(&image),
        Case::Htree => htree(&image),
    };
    match result {
        Ok(summary) => {
            println!("witness: {} ok: {summary}", case.name());
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("witness: {} failed: {message}", case.name());
            ExitCode::FAILURE
        }
    }
}

#[derive(Clone, Copy)]
enum Case {
    OneK,
    Htree,
}

impl Case {
    fn name(self) -> &'static str {
        match self {
            Case::OneK => "1k",
            Case::Htree => "htree",
        }
    }
}

fn one_k(image: &[u8]) -> Result<String, String> {
    let root = RootFacts::decode(image)?;
    expect(root.extents_flag, "root inode is extent-mapped")?;
    expect(
        !root.index_flag,
        "1k fixture root directory carries no EXT4_INDEX_FL",
    )?;
    expect(root.size == 1024, "1k fixture root directory is one block")?;
    expect(
        root.extent_depth == 0,
        "1k fixture root extent tree is depth 0",
    )?;

    let mut buffer = [0u8; 4096];
    let copied = read_root_file(image, b"hello", &mut buffer).map_err(show)?;
    expect(&buffer[..copied] == HELLO, "hello content")?;

    let copied = read_root_file(image, b"two", &mut buffer).map_err(show)?;
    expect(copied == 1500, "two is 1500 bytes")?;
    expect(two_pattern(&buffer[..copied]), "two content pattern")?;

    let copied = read_root_file(image, b"empt", &mut buffer).map_err(show)?;
    expect(copied == 0, "empt is empty")?;

    expect(
        read_root_file(image, b"link", &mut buffer) == Err(Error::NotRegular),
        "fast symlink refused as not regular",
    )?;
    expect(
        read_root_file(image, b"lost+found", &mut buffer) == Err(Error::NotRegular),
        "directory entry refused as not regular",
    )?;
    expect(
        read_root_file(image, b"absent", &mut buffer) == Err(Error::NotFound),
        "absent name refused",
    )?;
    expect(
        read_root_file(image, b".", &mut buffer) == Err(Error::BadName),
        "dot refused",
    )?;

    let mut short = [0u8; 14];
    expect(
        read_root_file(image, b"hello", &mut short) == Err(Error::BufferTooSmall),
        "one byte short is refused",
    )?;
    expect(
        short.iter().all(|byte| *byte == 0),
        "refusal left buffer untouched",
    )?;

    Ok(format!(
        "hello={} two=1500 empt=0; root dir {} bytes, {} extents, depth 0",
        copied_hello(),
        root.size,
        root.extent_count
    ))
}

fn htree(image: &[u8]) -> Result<String, String> {
    let root = RootFacts::decode(image)?;
    expect(root.extents_flag, "root inode is extent-mapped")?;
    expect(
        !root.index_flag,
        "htree fixture root directory carries no EXT4_INDEX_FL",
    )?;
    expect(
        root.size == 5120,
        "htree fixture root directory is five blocks",
    )?;
    expect(
        root.extent_depth == 1,
        "htree fixture root extent tree is depth 1",
    )?;
    expect(
        root.extent_count == 1,
        "root index node holds one index entry",
    )?;

    let mut buffer = [0u8; 4096];
    let copied = read_root_file(image, b"hello", &mut buffer).map_err(show)?;
    expect(&buffer[..copied] == HELLO, "hello content")?;
    for item in ["item-00", "item-40", "item-79"] {
        let name = format!("{item}-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let copied = read_root_file(image, name.as_bytes(), &mut buffer).map_err(show)?;
        let number = &item[5..7];
        let expected = format!("entry {number}\n");
        expect(
            &buffer[..copied] == expected.as_bytes(),
            &format!("{item} content"),
        )?;
    }
    expect(
        read_root_file(image, b"nope", &mut buffer) == Err(Error::NotFound),
        "absent name refused",
    )?;
    expect(
        read_root_file(image, b"link", &mut buffer) == Err(Error::NotFound),
        "this fixture has no link entry",
    )?;

    Ok(format!(
        "hello + item-00/40/79 read from a {} byte, depth 1 extent tree, five block root directory",
        root.size
    ))
}

fn copied_hello() -> usize {
    HELLO.len()
}

fn two_pattern(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| *byte == (index.wrapping_mul(7).wrapping_add(3) & 0xff) as u8)
}

fn show(error: Error) -> String {
    format!("library refused: {error}")
}

fn expect(condition: bool, what: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(format!("expected {what}"))
    }
}

/// Root inode facts decoded here, independently of `m7_ext4_read`.
struct RootFacts {
    size: u32,
    extents_flag: bool,
    index_flag: bool,
    extent_depth: u16,
    extent_count: u16,
}

impl RootFacts {
    fn decode(image: &[u8]) -> Result<Self, String> {
        let u16_at = |offset: usize| -> Result<u16, String> {
            let bytes = image
                .get(offset..offset + 2)
                .ok_or_else(|| format!("image ends before offset {offset}"))?;
            Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
        };
        let u32_at = |offset: usize| -> Result<u32, String> {
            let bytes = image
                .get(offset..offset + 4)
                .ok_or_else(|| format!("image ends before offset {offset}"))?;
            Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        };

        let superblock = 1024;
        if u16_at(superblock + 0x38)? != 0xEF53 {
            return Err("not an ext4 superblock".into());
        }
        let block_size = 1024usize << u32_at(superblock + 0x18)?;
        let first_data_block = u32_at(superblock + 0x14)? as usize;
        let inode_size = u16_at(superblock + 0x58)? as usize;
        let group_desc = (first_data_block + 1) * block_size;
        let inode_table = u32_at(group_desc + 8)? as usize;
        // Root is inode 2, the second slot of group 0's inode table.
        let inode = inode_table * block_size + inode_size;

        let flags = u32_at(inode + 0x20)?;
        let extent_header = inode + 0x28;
        if u16_at(extent_header)? != 0xF30A {
            return Err("root inode has no extent header".into());
        }
        Ok(Self {
            size: u32_at(inode + 0x4)?,
            extents_flag: flags & 0x0008_0000 != 0,
            index_flag: flags & 0x0000_1000 != 0,
            extent_depth: u16_at(extent_header + 6)?,
            extent_count: u16_at(extent_header + 2)?,
        })
    }
}
