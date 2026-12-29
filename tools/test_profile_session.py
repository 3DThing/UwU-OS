import unittest

from profile_session import engine_counters, engine_deltas, frame_summary, proc_stat, pss_kib, thread_usage


class ProfileTests(unittest.TestCase):
    def test_proc_stat_with_parentheses(self):
        fields = ["S"] + ["0"] * 21
        fields[7] = "71"
        fields[11], fields[12], fields[19] = "12", "8", "1234"
        self.assertEqual(proc_stat("1 (a ) b) " + " ".join(fields)),
                         {"comm": "a ) b", "ticks": 20, "minor_faults": 71, "start": 1234})

    def test_thread_usage_skips_reused_tid(self):
        before = {("1", 10, "main"): 100, ("2", 12, "worker"): 0}
        after = {("1", 10, "main"): 20000100, ("2", 15, "worker"): 9000000}
        self.assertEqual(thread_usage(before, after, 2),
                         [{"tid": 1, "name": "main", "cpu_pct_one_core": 1.0}])

    def test_pss_not_rss(self):
        self.assertEqual(pss_kib("Rss: 900 kB\nPss: 400 kB\n"), 400)
        self.assertIsNone(pss_kib("Rss: 900 kB\n"))

    def test_drm_duplicate_fds(self):
        one = "drm-driver: i915\ndrm-pdev: 0000:00:02.0\ndrm-client-id: 7\ndrm-engine-render: 100 ns\n"
        later = one.replace("100 ns", "100000100 ns")
        self.assertEqual(engine_deltas(engine_counters([one, one]), engine_counters([later, later]), 1),
                         {"i915/0000:00:02.0/drm-engine-render": 10.0})
        self.assertIsNone(engine_deltas(None, engine_counters([later]), 1))

    def test_debug_frame_summary(self):
        lines = [
            'DEBUG Queued DRM frame output="DP-1" damaged_pixels=120 direct_scanout=true cursor_plane=true frame_us=50 waiting_for_fence=false',
            'DEBUG Queued DRM frame output="DP-1" damaged_pixels=30 direct_scanout=false cursor_plane=false frame_us=100 waiting_for_fence=true',
            'DEBUG No-damage DRM frame output="DP-1" cursor_only=true',
        ]
        lines.append('DEBUG uwu_redraw: Redraw event reason="panel_animation"')
        reasons = {}
        data = frame_summary(lines, reasons)["DP-1"]
        self.assertEqual(reasons, {"panel_animation": 1})
        self.assertEqual(data["cursor_only_attempts"], 1)
        self.assertEqual(data["direct_scanout_pct_of_queued"], 50)
        self.assertEqual(data["frame_us_p95"], 100)
        self.assertEqual(data["empty"], 1)
        self.assertEqual(data["mean_damaged_pixels"], 75)


if __name__ == "__main__":
    unittest.main()
