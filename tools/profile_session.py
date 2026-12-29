#!/usr/bin/env python3
"""Measure a running Linux compositor without changing its rendering settings."""
import argparse
import datetime
import json
import math
import os
from pathlib import Path
import platform
import re
import statistics
import time

ANSI = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")
FIELD = re.compile(r"\b(output|frame_us|damaged_pixels|direct_scanout|cursor_plane|waiting_for_fence|cursor_only|cached_desktop)=(\"[^\"]*\"|[^\s]+)")


def proc_stat(text):
    # The comm field can contain spaces and closing parentheses.
    left, right = text.index("("), text.rindex(")")
    fields = text[right + 2:].split()
    return {
        "comm": text[left + 1:right],
        "minor_faults": int(fields[7]),
        "ticks": int(fields[11]) + int(fields[12]),
        "start": int(fields[19]),
    }


def proc_status(text):
    values = {}
    for line in text.splitlines():
        key, sep, value = line.partition(":")
        if sep and key in ("voluntary_ctxt_switches", "nonvoluntary_ctxt_switches"):
            values[key] = int(value.strip())
    return values


def pss_kib(text):
    for line in text.splitlines():
        if line.startswith("Pss:"):
            return int(line.split()[1])
    return None


def engine_counters(texts):
    # Multiple FDs can describe the same DRM client; count it once.
    clients = {}
    for text in texts:
        fields = {}
        for line in text.splitlines():
            key, sep, value = line.partition(":")
            if sep:
                fields[key] = value.strip()
        if "drm-driver" not in fields or "drm-client-id" not in fields:
            continue
        client = (fields["drm-driver"], fields.get("drm-pdev", ""),
                  fields["drm-client-id"])
        engines = clients.setdefault(client, {})
        for key, value in fields.items():
            if key.startswith("drm-engine-"):
                parts = value.split()
                if len(parts) == 2 and parts[1] == "ns" and parts[0].isdigit():
                    engines[key] = max(engines.get(key, 0), int(parts[0]))
    return clients


def read_engines(root):
    try:
        paths = list((root / "fdinfo").iterdir())
    except OSError:
        return None
    texts = []
    for path in paths:
        try:
            texts.append(path.read_text())
        except OSError:
            # FDs may be opened/closed while enumerating.
            continue
    counters = engine_counters(texts)
    return counters if counters and any(counters.values()) else None


def engine_deltas(before, after, elapsed):
    if not before or not after:
        return None
    result = {}
    for client in before.keys() & after.keys():
        for engine in before[client].keys() & after[client].keys():
            delta = after[client][engine] - before[client][engine]
            if delta < 0:
                continue
            key = "/".join((client[0], client[1] or "unknown-device", engine))
            result[key] = result.get(key, 0) + delta
    # Percent of one engine's wall time; several clients may sum above 100%.
    return {key: round(delta / (elapsed * 1e9) * 100, 4)
            for key, delta in sorted(result.items())} or None


def optional_text(path):
    try:
        return path.read_text()
    except OSError:
        return ""


def thread_times(root):
    # schedstat has nanosecond resolution even for infrequent worker wakeups.
    counters = {}
    for task in (root / "task").glob("[0-9]*"):
        try:
            stat = proc_stat((task / "stat").read_text())
            runtime = int((task / "schedstat").read_text().split()[0])
        except (OSError, ValueError, IndexError):
            continue
        counters[(task.name, stat["start"], stat["comm"])] = runtime
    return counters


def thread_usage(before, after, elapsed):
    # Only compare threads present at both boundaries. TIDs can be reused.
    usage = []
    for key in before.keys() & after.keys():
        delta = after[key] - before[key]
        if delta > 0:
            usage.append({"tid": int(key[0]), "name": key[2],
                          "cpu_pct_one_core": round(delta / (elapsed * 1e7), 4)})
    return sorted(usage, key=lambda row: (-row["cpu_pct_one_core"], row["tid"]))


def snapshot(pid):
    root = Path("/proc") / str(pid)
    before = proc_stat((root / "stat").read_text())
    main = proc_stat((root / "task" / str(pid) / "stat").read_text())
    status = proc_status(optional_text(root / "task" / str(pid) / "status"))
    rollup = optional_text(root / "smaps_rollup")
    pss = pss_kib(rollup)
    parts = {key: int(value.split()[0]) for line in rollup.splitlines()
             for key, _, value in [line.partition(":")]
             if key in {"Pss_Anon", "Pss_File", "Pss_Shmem"}}
    engines = read_engines(root)
    after = proc_stat((root / "stat").read_text())
    if before["start"] != after["start"] or main["start"] != after["start"]:
        raise RuntimeError("PID was reused during sampling")
    return {"time": time.monotonic(), "process": after, "main_ticks": main["ticks"],
            "pss_kib": pss, "parts": parts, "switches": status, "engines": engines}


def percentile(values, fraction):
    if not values:
        return None
    return sorted(values)[max(0, math.ceil(len(values) * fraction) - 1)]


def frame_summary(lines, reasons=None):
    outputs = {}
    for line in lines:
        line = ANSI.sub("", line)
        if reasons is not None and "Redraw event" in line and "uwu_redraw" in line:
            match = re.search(r'\breason="?([a-z_]+)', line)
            if match:
                key = match.group(1)
                reasons[key] = reasons.get(key, 0) + 1
        queued = "Queued DRM frame" in line
        empty = "No-damage DRM frame" in line
        if not (queued or empty):
            continue
        fields = {key: value.strip('"') for key, value in FIELD.findall(line)}
        if "output" not in fields:
            continue
        item = outputs.setdefault(fields["output"], {
            "queued": 0, "empty": 0, "direct_scanout": 0,
            "cursor_only_attempts": 0, "cached_desktop_attempts": 0,
            "cursor_plane": 0, "waiting_for_fence": 0, "times_us": [],
            "damaged_pixels": [],
        })
        for key in ("cursor_only", "cached_desktop"):
            item[key + "_attempts"] += fields.get(key) == "true"
        if empty:
            item["empty"] += 1
            continue
        item["queued"] += 1
        for key in ("direct_scanout", "cursor_plane", "waiting_for_fence"):
            item[key] += fields.get(key) == "true"
        for field, key in (("frame_us", "times_us"), ("damaged_pixels", "damaged_pixels")):
            if fields.get(field, "").isdigit():
                item[key].append(int(fields[field]))
    for item in outputs.values():
        times = item.pop("times_us")
        pixels = item.pop("damaged_pixels")
        item["frame_us_p50"] = percentile(times, .5)
        item["frame_us_p95"] = percentile(times, .95)
        item["frame_us_max"] = max(times, default=None)
        item["mean_damaged_pixels"] = statistics.mean(pixels) if pixels else None
        item["direct_scanout_pct_of_queued"] = (
            round(item["direct_scanout"] / item["queued"] * 100, 2)
            if item["queued"] else None)
    return outputs


def measure(args):
    log = None
    if args.log:
        log = args.log.open("r", encoding="utf-8", errors="replace")
        log.seek(0, os.SEEK_END)
    try:
        root = Path("/proc") / str(args.pid)
        first = snapshot(args.pid)
        threads = thread_times(root)
        samples = [first]
        deadline = first["time"] + args.duration
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                break
            time.sleep(min(args.interval, left))
            current = snapshot(args.pid)
            if current["process"]["start"] != first["process"]["start"]:
                raise RuntimeError("Process restarted or PID was reused")
            samples.append(current)
        last = samples[-1]
        end_threads = thread_times(root)
        elapsed = last["time"] - first["time"]
        if elapsed <= 0:
            raise RuntimeError("No complete measurement interval")
        hz = os.sysconf("SC_CLK_TCK")
        cpu = (last["process"]["ticks"] - first["process"]["ticks"]) / hz
        main = (last["main_ticks"] - first["main_ticks"]) / hz
        pss = [sample["pss_kib"] for sample in samples if sample["pss_kib"] is not None]
        switches = {key: last["switches"][key] - value
                    for key, value in first["switches"].items()
                    if key in last["switches"]}
        reasons = {}
        data = {
            "schema": 1,
            "label": args.label,
            "revision": args.revision,
            "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
            "kernel": platform.release(),
            "machine": platform.machine(),
            "pid": args.pid,
            "process": first["process"]["comm"],
            "elapsed_s": round(elapsed, 4),
            "samples": len(samples),
            "cpu_seconds": round(cpu, 4),
            # Includes all mappings, not exclusively Wayland SHM buffers.
            "minor_faults_per_second": round(
                (last["process"]["minor_faults"] - first["process"]["minor_faults"]) / elapsed, 2),
            "cpu_pct_one_core": round(cpu / elapsed * 100, 4),
            "main_thread_cpu_pct_one_core": round(main / elapsed * 100, 4),
            "pss_mib_mean": round(statistics.mean(pss) / 1024, 4) if pss else None,
            "pss_mib_mean_by_type": {
                key: round(statistics.mean(s["parts"][key] for s in samples) / 1024, 4)
                for key in first["parts"] if all(key in s["parts"] for s in samples)
            } or None,
            "persistent_threads": thread_usage(threads, end_threads, elapsed) or None,
            "pss_mib_peak": round(max(pss) / 1024, 4) if pss else None,
            "main_thread_context_switches": switches or None,
            "drm_engine_busy_pct": engine_deltas(first["engines"], last["engines"], elapsed),
            "frames": frame_summary(log, reasons) if log else None,
            "redraw_events": reasons if log else None,
        }
        # A missing GPU counter or debug trace is unknown, not zero GPU use.
        return data
    finally:
        if log:
            log.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pid", type=int, required=True)
    parser.add_argument("--duration", type=float, default=60)
    parser.add_argument("--interval", type=float, default=5)
    parser.add_argument("--label", required=True, help="Scenario and backend")
    parser.add_argument("--revision", required=True, help="Exact binary commit/package")
    parser.add_argument("--log", type=Path, help="Optional DRM debug log, only appended lines are measured")
    parser.add_argument("--output", type=Path, help="New JSON report; existing files are not overwritten")
    args = parser.parse_args()
    if args.pid <= 0 or not all(math.isfinite(v) and v > 0 for v in (args.duration, args.interval)):
        parser.error("PID, duration and interval must be finite and positive")
    try:
        data = measure(args)
        result = json.dumps(data, ensure_ascii=False, indent=2) + "\n"
        if args.output:
            with args.output.open("x", encoding="utf-8") as file:
                file.write(result)
        print(result, end="")
    except (OSError, ValueError, RuntimeError) as error:
        parser.exit(1, f"uwu-profile: {error}\n")


if __name__ == "__main__":
    main()
