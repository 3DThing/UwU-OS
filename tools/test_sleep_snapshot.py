import tempfile
import unittest
from pathlib import Path
from sleep_snapshot import modes, power_supplies, compare, battery_delta


class SleepSnapshotTests(unittest.TestCase):
    def test_selected_sleep_mode(self):
        self.assertEqual(modes("s2idle [deep]"),
                         {"available": ["s2idle", "deep"], "selected": "deep"})
        self.assertEqual(modes(None)["available"], [])

    def test_missing_energy_is_not_zero(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            battery = root / "BAT0"
            battery.mkdir()
            (battery / "type").write_text("Battery")
            (battery / "charge_now").write_text("50000")
            power = power_supplies(root)
            self.assertIsNone(power["batteries"]["BAT0"]["energy_uwh"])
            self.assertIsNone(battery_delta(power, power)[0])

    def fixture(self):
        return {
            "schema": 1, "revision": "test", "boot_id": "boot",
            "boottime_ns": 10_000_000_000, "monotonic_ns": 10_000_000_000,
            "mem_sleep": modes("[s2idle] deep"),
            "power": {"external_sources": {"AC": 0}, "batteries": {
                "BAT0": {"energy_uwh": 40_000_000, "full_uwh": 50_000_000,
                         "status": "Discharging"}}},
            "suspend_stats": {"success": 2, "fail": 0},
        }

    def test_charge_estimate(self):
        a, b = self.fixture(), self.fixture()
        for sample, charge, voltage in [(a, 3000000, 8000000), (b, 2900000, 7600000)]:
            sample["power"]["batteries"]["BAT0"].update(
                energy_uwh=None, charge_uah=charge, voltage_uv=voltage)
        data = compare(a, b)
        self.assertTrue(data["energy_estimated"])
        self.assertAlmostEqual(data["energy_delta_wh"], .78)
        self.assertIsNone(compare(b, a)["energy_delta_wh"])
        b["power"]["batteries"]["BAT0"]["voltage_uv"] = 0
        self.assertIsNone(compare(a, b)["energy_delta_wh"])

    def test_suspend_duration_and_energy(self):
        a, b = self.fixture(), self.fixture()
        b["boottime_ns"] += 3600 * 10**9
        b["monotonic_ns"] += 2 * 10**9
        b["power"]["batteries"]["BAT0"]["energy_uwh"] -= 500_000
        b["suspend_stats"]["success"] += 1
        data = compare(a, b)
        self.assertEqual(data["suspended_seconds"], 3598)
        self.assertEqual(data["energy_delta_wh"], .5)
        self.assertEqual(data["average_interval_w"], .5)
        self.assertEqual(data["suspend_counter_deltas"]["success"], 1)

    def test_boot_and_power_changes_are_not_valid_measurements(self):
        a, b = self.fixture(), self.fixture()
        b["boot_id"] = "new"
        self.assertIsNone(compare(a, b)["suspended_seconds"])
        b["boot_id"] = a["boot_id"]
        b["power"]["external_sources"]["AC"] = 1
        self.assertIsNone(compare(a, b)["energy_delta_wh"])


if __name__ == "__main__":
    unittest.main()
