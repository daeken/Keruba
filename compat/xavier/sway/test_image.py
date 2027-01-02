"""Offline image construction with tiny fixtures, no driver binaries."""
import argparse
from hashlib import sha256
import importlib.util
import io
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location("sway_image", Path(__file__).with_name("image.py"))
image = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(image)


def packed(path, names, link=None):
    with tarfile.open(path, "w:gz") as bundle:
        for name in names:
            data = name.encode("ascii")
            entry = tarfile.TarInfo(name)
            entry.size = len(data)
            bundle.addfile(entry, io.BytesIO(data))
        if link:
            entry = tarfile.TarInfo(link[0])
            entry.type = tarfile.SYMTYPE
            entry.linkname = link[1]
            bundle.addfile(entry)


class ImageTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        kits = {}
        for key, (component, files) in image.KITS.items():
            kits[key] = self.root / f"{key}.tar.gz"
            packed(kits[key], [f"opt/{component}/{f}" for f in files])
        self.args = argparse.Namespace(base=self.root / "base", output=self.root / "new root",
                                       cuda_lib=None, ptx=None, tide=None, hdmi_clip=None, seat=None, **kits)
        self.temp = self.root / "stage"
        self.temp.mkdir()

    def test_layout_and_manifest(self):
        files = image.stage(self.args, self.temp)
        self.assertEqual(sorted(path.name for path in files),
                         ["SHA256SUMS", "demos.tgz", "run-demos", "sway.tgz", "weston.tgz", "zink.tgz"])
        hashes = (self.temp / "SHA256SUMS").read_text()
        self.assertEqual(len(hashes.splitlines()), 5)
        for line in hashes.splitlines():
            digest, name = line.split("  ")
            self.assertEqual(digest, sha256((self.temp / name).read_bytes()).hexdigest())

    def test_component_boundary(self):
        path = self.args.demos
        prefix = "opt/wayland-demos/"
        names = [prefix + rel for rel in image.KITS["demos"][1]]
        for extra, link in [
            (["opt/sway/run"], None), ([prefix + "../d"], None), ([prefix + "run"], None),
            ([], (prefix + "lib", "../../weston/lib")),
            ([prefix + "lib/file"], (prefix + "lib", "usr")),
            ([], (prefix + "lib", "/lib")),
        ]:
            packed(path, names + extra, link)
            with self.subTest(extra=extra, link=link), self.assertRaises(ValueError):
                image.check_kit(path, "demos")
        packed(path, names[:-1])
        with self.assertRaisesRegex(ValueError, "missing"):
            image.check_kit(path, "demos")

    def test_cuda_uses_only_requested_libraries(self):
        client, ptx = self.root / "client", self.root / "ptx"
        client.write_bytes(b"test executable")
        ptx.write_bytes(b"test shader")
        for name in (*image.DRIVER, "libc.so.6", "unrelated"):
            (self.root / name).write_text(name)
        kit = self.root / "cuda.tgz"
        image.cuda_kit(kit, self.root, client, ptx)
        with tarfile.open(kit) as archive:
            self.assertEqual(set(archive.getnames()),
                             {"opt/cuda/lib/" + name for name in image.DRIVER}
                             | {"opt/tide/tide-dmabuf", "opt/tide/tide.ptx"})
            self.assertEqual(archive.getmember("opt/tide/tide-dmabuf").mode, 0o755)

    @unittest.skipUnless(all(shutil.which(name) for name in
                             ("mke2fs", "e2fsck", "resize2fs", "debugfs")), "requires e2fsprogs")
    def test_copy_expand_and_read_back(self):
        root = self.root / "root"
        for directory in ("etc/profile.d", "usr/local/share", "usr/local/bin"):
            (root / directory).mkdir(parents=True)
        (root / "usr/local/share/xavier-ext4-marker").write_bytes(b"keruba-xavier-ext4-persistence-v1\n")
        self.args.seat = self.root / "test seat"
        self.args.seat.write_bytes(b"console fixture")
        base, out = self.args.base, self.args.output
        with base.open("xb") as empty:
            empty.truncate(64 * image.MIB)
        subprocess.run(["mke2fs", "-q", "-t", "ext4", "-F", "-b", "4096", "-d", root, base], check=True)
        original = image.digest(base)
        expected = image.create(self.args)
        self.assertEqual(image.digest(base), original)
        self.assertEqual(out.stat().st_size, image.IMAGE_MIB * image.MIB)
        self.assertEqual(out.stat().st_mode & 0o777, 0o600)
        self.assertEqual(image.digest(out), expected)
        profile = subprocess.check_output(["debugfs", "-R", "cat " + image.PROFILE, out])
        self.assertIn(b"keruba-desktop demo", profile)
        self.assertNotIn(b"--cuda", profile)
        self.assertNotIn(b"--capture", profile)
        for name, data in (("keruba-seat", b"console fixture"),
                           ("coldplug.sh", (image.HERE.parent / "input/coldplug.sh").read_bytes())):
            got = subprocess.check_output(["debugfs", "-R", f"cat {image.DEST}/{name}", out])
            self.assertEqual(got, data)
        with self.assertRaisesRegex(ValueError, "output exists"):
            image.create(self.args)
        self.assertEqual(image.digest(out), expected)


if __name__ == "__main__":
    unittest.main()
