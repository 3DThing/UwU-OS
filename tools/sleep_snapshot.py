#!/usr/bin/env python3
"""Read-only native sleep diagnostics. No suspend request or sysfs writes."""
import argparse
import datetime
import json
import platform
from pathlib import Path
import time

SCHEMA = 1


def read(path):
    try:
        return path.read_text().strip()
    except OSError:
        return None


def number(path):
    value = read(path)
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def modes(value):
    if not value:
        return {"available": [], "selected": None}
    tokens = value.split()
    selected = next((token[1:-1] for token in tokens
                     if token.startswith("[") and token.endswith("]")), None)
    return {"available": [token.strip("[]") for token in tokens],
            "selected": selected}


def children(path):
    try:
        return sorted(path.iterdir())
    except OSError:
        return []


def power_supplies(root):
    batteries, sources = {}, {}
    for entry in children(root):
        kind = read(entry / "type")
        if kind == "Battery":
            if number(entry / "present") == 0:
                continue
            # Energy counters are already in micro-watt-hours; charge_now
            # (micro-ampere-hours) is not an energy counter.
            batteries[entry.name] = {
                "energy_uwh": number(entry / "energy_now"),
                "full_uwh": number(entry / "energy_full"),
                "charge_uah": number(entry / "charge_now"),
                "voltage_uv": number(entry / "voltage_now"),
                "capacity_pct": number(entry / "capacity"),
                "status": read(entry / "status"),
                "technology": read(entry / "technology"),
            }
        else:
            online = number(entry / "online")
            if online is not None:
                sources[entry.name] = online
    return {"batteries": batteries, "external_sources": sources}


def suspend_stats(root):
    values = {}
    for entry in children(root):
        value = number(entry)
        if value is not None:
            values[entry.name] = value
        elif entry.name.startswith("last_failed"):
            values[entry.name] = read(entry)
    return values or None


def snapshot(label, revision, sys=Path("/sys"), proc=Path("/proc")):
    # CLOCK_BOOTTIME counts suspend; CLOCK_MONOTONIC does not on Linux.
    return {
        "schema": SCHEMA,
        "label": label,
        "revision": revision,
        "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "kernel": platform.release(),
        "boot_id": read(proc / "sys/kernel/random/boot_id"),
        "boottime_ns": time.clock_gettime_ns(time.CLOCK_BOOTTIME),
        "monotonic_ns": time.monotonic_ns(),
        "sleep_states": modes(read(sys / "power/state")),
        "mem_sleep": modes(read(sys / "power/mem_sleep")),
        "hibernate_modes": modes(read(sys / "power/disk")),
        "power": power_supplies(sys / "class/power_supply"),
        "suspend_stats": suspend_stats(sys / "power/suspend_stats"),
        "acpi_wakeup": read(proc / "acpi/wakeup"),
    }


def battery_delta(before, after):
    a, b = before["batteries"], after["batteries"]
    if not a or a.keys() != b.keys():
        return None, "battery set unavailable or changed"
    if before["external_sources"] != after["external_sources"]:
        return None, "external power status changed"
    if any(before["external_sources"].values()) or any(after["external_sources"].values()):
        return None, "external power connected at an endpoint"
    if any(a[key]["status"] != "Discharging" or b[key]["status"] != "Discharging"
           for key in a):
        return None, "battery not discharging at both endpoints"
    delta = 0
    for key, start in a.items():
        end = b[key]
        if start["energy_uwh"] is not None and end["energy_uwh"] is not None:
            if start["full_uwh"] != end["full_uwh"]:
                return None, "battery full-energy estimate changed"
            change = start["energy_uwh"] - end["energy_uwh"]
        else:
            if any(sample.get("charge_uah") is None or sample["charge_uah"] < 0
                   or (sample.get("voltage_uv") or 0) <= 0 for sample in (start, end)):
                return None, "missing energy or charge and voltage counters"
            # µAh × mean endpoint voltage in volts gives estimated µWh.
            change = ((start["charge_uah"] - end["charge_uah"])
                      * (start["voltage_uv"] + end["voltage_uv"]) / 2e6)
        if change < 0:
            return None, "energy or charge counter increased"
        delta += change
    return delta / 1e6, None


def compare(before, after):
    if before.get("schema") != SCHEMA or after.get("schema") != SCHEMA:
        raise ValueError("Unsupported snapshot schema")
    same_boot = bool(before.get("boot_id")) and before["boot_id"] == after.get("boot_id")
    elapsed = awake = suspended = None
    if same_boot:
        elapsed = (after["boottime_ns"] - before["boottime_ns"]) / 1e9
        awake = (after["monotonic_ns"] - before["monotonic_ns"]) / 1e9
        if elapsed < 0 or awake < 0 or elapsed + .01 < awake:
            raise ValueError("Snapshots are not in chronological order or clocks are inconsistent")
        suspended = max(0, elapsed - awake)
    energy, reason = battery_delta(before["power"], after["power"])
    if not same_boot:
        energy, reason = None, "boot identity changed or unavailable"
    old_stats = before.get("suspend_stats") or {}
    new_stats = after.get("suspend_stats") or {}
    stats = {key: new_stats[key] - value for key, value in old_stats.items()
             if same_boot and isinstance(value, int) and isinstance(new_stats.get(key), int)
             and new_stats[key] >= value}
    return {
        "schema": SCHEMA,
        "before_revision": before["revision"],
        "after_revision": after["revision"],
        "same_boot": same_boot,
        "same_revision": before["revision"] == after["revision"],
        "same_mem_sleep": before["mem_sleep"] == after["mem_sleep"],
        "elapsed_seconds": elapsed,
        "awake_seconds": awake,
        "suspended_seconds": suspended,
        "energy_estimated": energy is not None and any(
            battery["energy_uwh"] is None for sample in (before, after)
            for battery in sample["power"]["batteries"].values()),
        "energy_delta_wh": energy,
        "energy_unavailable_reason": reason,
        # This includes the transition and any awake time inside the interval.
        "average_interval_w": energy * 3600 / elapsed if energy is not None and elapsed else None,
        "suspend_counter_deltas": stats or None,
        "last_failed_device": new_stats.get("last_failed_dev"),
        "last_failed_step": new_stats.get("last_failed_step"),
        "notes": [
            "The energy interval includes preparation, resume and awake time.",
            "AC changes between snapshots may be invisible; keep the same external-power state.",
            "Battery estimates are quantized and may drift. Use long repeated cycles.",
            "A successful suspend counter does not prove deep platform residency.",
        ],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    capture = commands.add_parser("snapshot")
    capture.add_argument("--label", required=True)
    capture.add_argument("--revision", required=True)
    capture.add_argument("--output", type=Path, required=True)
    diff = commands.add_parser("compare")
    diff.add_argument("before", type=Path)
    diff.add_argument("after", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "snapshot":
            data = snapshot(args.label, args.revision)
            # Never overwrite existing evidence.
            with args.output.open("x", encoding="utf-8") as file:
                json.dump(data, file, ensure_ascii=False, indent=2)
                file.write("\n")
        else:
            data = compare(json.loads(args.before.read_text()), json.loads(args.after.read_text()))
        print(json.dumps(data, ensure_ascii=False, indent=2))
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(1, f"uwu-sleep: {error}\n")


if __name__ == "__main__":
    main()
