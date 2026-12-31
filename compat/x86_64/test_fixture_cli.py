# SPDX-License-Identifier: MIT
"""Offline checks for choosing the guest and formatter at the fixture CLI."""

from contextlib import redirect_stdout
from importlib.util import module_from_spec, spec_from_file_location
import io
from pathlib import Path
import unittest
from unittest.mock import patch


spec = spec_from_file_location("ext4_fixture", Path(__file__).resolve().parents[1] / "ext4/fixture.py")
fixture = module_from_spec(spec)
spec.loader.exec_module(fixture)


class FixtureCommandTests(unittest.TestCase):
    def test_boot_uses_the_selected_binary_and_console(self):
        for flags, expected, x86 in (
            ([], fixture.BUSYBOX, False),
            (["--x86_64"], fixture.X86["GUESTBIN"] / "busybox", True),
            (["--x86_64", "--busybox", "my guest"], Path("my guest"), True),
        ):
            with self.subTest(flags=flags), patch.object(fixture, "_tar_input", side_effect=StopIteration) as pack:
                with self.assertRaises(StopIteration):
                    fixture.main(["create", "--boot", "--journal", *flags, "my disk"])
                pack.assert_called_once_with(False, expected, True, x86=x86)

    def test_check_uses_the_selected_formatter(self):
        for flags, x86 in (([], False), (["--x86_64"], True)):
            with self.subTest(flags=flags), patch.object(fixture, "check", return_value="clean\n") as check:
                with redirect_stdout(io.StringIO()) as out:
                    fixture.main(["check", *flags, "my disk"])
                check.assert_called_once_with(Path("my disk"), x86=x86)
                self.assertEqual(out.getvalue(), "clean\n")

    def test_native_formatter_is_limited_to_linux_x86_profile(self):
        for host in ("linux", "darwin"):
            with self.subTest(host=host), patch.object(fixture.sys, "platform", host):
                self.assertFalse(fixture.use_native(False))
                self.assertEqual(fixture.use_native(True), host == "linux")


if __name__ == "__main__":
    unittest.main()
