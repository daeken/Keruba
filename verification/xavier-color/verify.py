#!/usr/bin/env python3
"""Verify packed Xavier color arithmetic and test Rust and the native AArch64 path."""

from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

RGB = Path("kernel/linux/src/drm/rgb.rs")
GAMMA = RGB.with_name("gamma.rs")
SOURCE = RGB.with_name("rgb_math.rs")
PROOF = Path("verification/xavier-color/proof.rs")
NEON = Path("kernel/linux/src/xavier/kms/neon.rs")
NEON_TESTS = PROOF.with_name("neon_tests.rs")
BANKS = PROOF.with_name("banks.rs")
MUTATIONS = (
    (SOURCE, "using the low ramp byte", "(ramp >> 8) as usize", "(ramp & 0xff) as usize"),
    (SOURCE, "mirroring the packed channel positions",
     "(value as u32) << (channel * 8)", "(value as u32) << ((2 - channel) * 8)"),
    (SOURCE, "reading green from the XRGB unused byte",
     "(xrgb >> 8 & 0xff) as usize", "(xrgb >> 24 & 0xff) as usize"),
    (SOURCE, "using the blue input for the red channel", "channels[0][r]", "channels[0][b]"),
    (SOURCE, "crossing the red and blue tables",
     "let blue = channels[2][b];", "let blue = channels[0][b];"),
    (SOURCE, "clearing opaque alpha",
     "red | green | blue | 0xff00_0000", "red | green | blue"),
)

BANK_MUTATIONS = (
    (BANKS, "subtract the wrong bank width", "(index - 64) % 256", "(index - 65) % 256"),
    (BANKS, "drop the last byte of each bank", "0 <= index < 64", "0 <= index < 63"),
    (BANKS, "zero the previous destination on TBX miss", "else { prior }", "else { 0 }"),
    (BANKS, "read bytes from the wrong bank", "tbx(lut, 128, i2, second)", "tbx(lut, 64, i2, second)"),
    (BANKS, "keep BGR byte order", "(table_byte(lut, r), table_byte(lut, g), table_byte(lut, b), 255)",
     "(table_byte(lut, b), table_byte(lut, g), table_byte(lut, r), 255)"),
    (BANKS, "copy the input padding as alpha", "table_byte(lut, b), 255)", "table_byte(lut, b), _x)"),
)

NATIVE = '''
#[repr(C, align(4096))]
pub struct FramePage(pub [u8; 4096]);
#[path = "kernel/linux/src/drm/gamma.rs"]
mod gamma;
#[path = "kernel/linux/src/drm/rgb.rs"]
mod rgb;
#[cfg(target_arch = "aarch64")]
#[path = "kernel/linux/src/xavier/kms/neon.rs"]
mod neon;
#[cfg(target_arch = "aarch64")]
#[path = "verification/xavier-color/neon_tests.rs"]
mod neon_tests;
'''


def main():
    verus, host, env = pinned()
    with TemporaryDirectory(prefix="keruba-xavier-color-") as directory:
        scratch = Path(directory)
        for proof, sources, mutations in (
            (PROOF, (SOURCE, PROOF), MUTATIONS),
            (BANKS, (BANKS,), BANK_MUTATIONS),
        ):
            command = [verus, "--no-cheating", "--crate-type=lib", "--triggers-mode", "silent", str(proof)]
            subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
            inputs = {file: (ROOT / file).read_text() for file in sources}
            check_mutations(command, env, scratch, inputs, mutations)
        for file in (SOURCE, RGB, GAMMA, NEON, NEON_TESTS):
            (scratch / file).parent.mkdir(parents=True, exist_ok=True)
            (scratch / file).write_bytes((ROOT / file).read_bytes())
        (scratch / "native.rs").write_text(NATIVE)
        binary = scratch / "color-tests"
        subprocess.run([
            "rustc", "--edition", "2024", "--test", "--target", host, "-O", "native.rs", "-o", str(binary),
        ], cwd=scratch, env=env, check=True, timeout=60)
        subprocess.run([binary], cwd=scratch, env=env, check=True, timeout=60)


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"Xavier packed color verification failed: {error}")
