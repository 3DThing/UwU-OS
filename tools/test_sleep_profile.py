"""Offline regression tests for the installed pre-suspend hardware profile."""
import pathlib
import subprocess
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "packaging/arch/uwu-sleep-profile"


class SleepProfileTests(unittest.TestCase):
    def run_profile(self, *, vendor="Apple Inc.", product="MacBookAir7,2",
                    modes="s2idle [deep]", cmdline="quiet", missing=False, thunderbolt=False):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            dmi = root / "sys/class/dmi/id"
            dmi.mkdir(parents=True)
            (dmi / "sys_vendor").write_text(vendor + "\n")
            (dmi / "product_name").write_text(product + "\n")
            (root / "proc").mkdir()
            (root / "proc/cmdline").write_text(cmdline + "\n")
            path = root / "sys/power/mem_sleep"
            path.parent.mkdir(parents=True)
            if not missing:
                path.write_text(modes + "\n")
            if thunderbolt:
                (root / "run").mkdir()
                (root / "sys/bus/thunderbolt/devices/0-0").mkdir(parents=True)
                port = root / "sys/bus/pci/devices/0000:00:1c.4"
                (port / "firmware_node").mkdir(parents=True)
                (port / "firmware_node/path").write_text("\\_SB_.PCI0.RP05\n")
                (port / "power").mkdir()
                wake = port / "power/wakeup"
                wake.write_text("enabled\n")
                subprocess.run(["sh", str(SCRIPT), str(root)], check=True)
                self.assertEqual(path.read_text().strip(), "deep")
                self.assertEqual(wake.read_text().strip(), "disabled")
                subprocess.run(["sh", str(SCRIPT), "--restore", str(root)], check=True)
                self.assertEqual(wake.read_text().strip(), "enabled")
                self.assertEqual(path.read_text().strip(), "deep")
                path.write_text(modes + "\n")
            result = subprocess.run(["sh", str(SCRIPT), str(root)],
                                    capture_output=True, text=True, check=True)
            return (path.read_text().strip() if path.exists() else None,
                    result.stdout, result.stderr)

    def test_short_deep_cycle_restores_port_and_falls_back(self):
        self.assertEqual(self.run_profile(thunderbolt=True)[0], "s2idle")

    def test_selects_s2idle_on_verified_model(self):
        mode, output, _ = self.run_profile()
        self.assertEqual(mode, "s2idle")
        self.assertIn("selected s2idle", output)

    def test_already_selected_no_write(self):
        mode, output, _ = self.run_profile(modes="[s2idle] deep")
        self.assertEqual(mode, "[s2idle] deep")
        self.assertIn("already uses s2idle", output)

    def test_other_model_unchanged(self):
        self.assertEqual(self.run_profile(product="MacBookAir7,1")[0], "s2idle [deep]")
        self.assertEqual(self.run_profile(vendor="Other")[0], "s2idle [deep]")

    def test_explicit_kernel_override_unchanged(self):
        self.assertEqual(self.run_profile(cmdline="quiet mem_sleep_default=deep")[0],
                         "s2idle [deep]")

    def test_missing_and_unsupported_unchanged(self):
        self.assertIsNone(self.run_profile(missing=True)[0])
        self.assertEqual(self.run_profile(modes="[deep]")[0], "[deep]")

    def test_exact_mode_token(self):
        self.assertEqual(self.run_profile(modes="not-s2idle [deep]")[0],
                         "not-s2idle [deep]")


if __name__ == "__main__":
    unittest.main()
