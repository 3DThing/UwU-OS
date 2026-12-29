"""Export the active UwU OS appearance without session or device data."""
import argparse
import json
import os
from pathlib import Path
import subprocess
from zipfile import ZipFile, ZIP_DEFLATED

home = Path.home()
config = Path(os.getenv("XDG_CONFIG_HOME", home / ".config"))
data = Path(os.getenv("XDG_DATA_HOME", home / ".local/share"))
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("output", type=Path)
parser.add_argument("--name")
parser.add_argument("--builtin", choices=["PinkPie","ShadowPink","DarkOcean","BlueSea"])
args = parser.parse_args()
prefs = {} if args.builtin else json.loads((config / "uwu-os/session.json").read_text())
design = Path(__file__).resolve().parents[1] / "Design/PinkPie"
source = Path(prefs.get("theme") or design / "theme.json")
if args.builtin and args.builtin != "PinkPie":
    source = design / "Themes" / (args.builtin + ".json")
theme = json.loads(source.read_text())


def setting(key):
    return subprocess.check_output(
        ["gsettings", "get", "org.gnome.desktop.interface", key], text=True
    ).strip().strip("'")


def color(value):
    if isinstance(value, dict):
        return {k: color(v) for k, v in value.items()}
    if isinstance(value, list) and len(value) == 3 and all(type(x) is int for x in value):
        return "#" + bytes(value).hex().upper()
    return value


keys = "surface on_surface accent on_accent panel_surface panel_ink context_menu screenshot session_lock desktop_labels"
manifest = {
    "name": args.name or args.builtin or theme.get("name") or source.stem,
    "version": 1,
    "scheme": theme.get("scheme") or ("dark" if setting("color-scheme") == "prefer-dark" else "light"),
    "colors": {k: color(theme[k]) for k in keys.split() if theme.get(k) is not None},
    "panels": {k: v for k, v in prefs.get("panels", {}).items()
               if k not in ("indicator_rules", "menu_label", "tray_modules", "application_indicators")},
}
def present(value):
    if isinstance(value, dict):
        return {k: present(v) for k,v in value.items() if v is not None}
    return value


if theme.get("notifications"):
    manifest["notifications"] = present(theme["notifications"])
window = theme.get("window") or {}
for key, role in (("title","window.title"),("hover","button.hover.background")):
    if window.get(key) is not None:
        manifest["colors"][role] = color(window[key])
if window.get("controls"):
    side = "start" if window.get("left") else "end"
    manifest["layout"] = {"window.header": {side: window["controls"]}}
assets = source.with_name("assets.json")
assets = json.loads(assets.read_text()) if assets.exists() else {}
if assets.get("panel"):
    panel = assets["panel"]
    manifest.setdefault("layout", {})["panel.menu"] = {
        "gap_px": panel["label_x"] - panel["logo_x"] - panel["logo_size"]}

icons = None if args.builtin else setting("icon-theme")
roots = [data / "icons", home / ".icons", Path("/usr/share/icons")]
icon_dir = icons and next((p / icons for p in roots if (p / icons / "index.theme").is_file()), None)
cursor = prefs.get("cursor_theme") or theme.get("cursor_theme")
wallpaper = prefs.get("wallpaper") or theme.get("wallpaper")
if args.builtin:
    icon_dir = design / "Icons" if args.builtin in ("PinkPie", "ShadowPink") else design.parent / "Icons" / ("DarkBluePie" if args.builtin == "BlueSea" else "BluePie")
    cursor = design.parent / "Icons" / Path(cursor).name
logo = icon_dir / "uwu-os.svg" if args.builtin else source.parent / "Icons/uwu-os.svg"
if not logo.exists():
    logo = design / "Icons/uwu-os.svg"


def tree(folder, prefix):
    for file in sorted(folder.rglob("*")):
        if file.is_file() and (file.suffix.lower() in (".svg", ".png", ".txt")
                               or file.name == "index.theme" or file.parent.name == "cursors"):
            if not file.resolve().is_relative_to(folder.resolve()):
                raise ValueError(file)
            archive.write(file, prefix + "/" + file.relative_to(folder).as_posix())


with ZipFile(args.output, "x", ZIP_DEFLATED) as archive:
    if wallpaper:
        archive.write(source.parent / wallpaper, "wallpapers/desktop.png")
        manifest["wallpaper"] = {"file": "wallpapers/desktop.png", "fit": "cover"}
    if cursor:
        folder = Path(cursor).resolve()
        tree(folder, "cursors/" + folder.name)
        manifest["cursor"] = {"set": folder.name}
    archive.write(logo, "custom/menu.svg")
    manifest["icons"] = {"overrides": {"shell.menu": "custom/menu.svg"}}
    for key, file in assets.get("icons", {}).items():
        if key == "shell.menu":
            continue
        dest = "custom/" + key + Path(file).suffix
        archive.write(file, dest)
        manifest["icons"]["overrides"][key] = dest
    for role, prefix in [("interface", ""), ("window.title", "title_")]:
        font = present({"family": window.get(prefix+"font"), "size_px": window.get(prefix+"size"),
                        "weight": window.get(prefix+"weight")})
        file = assets.get("fonts", {}).get(role)
        if file:
            font.pop("family", None)
            font["file"] = "fonts/" + role + Path(file).suffix
            archive.write(file, font["file"])
        if font:
            manifest.setdefault("fonts", {})[role] = font
    if icon_dir:
        icon_dir = icon_dir.resolve()
        icons = "PinkPie" if icon_dir == design / "Icons" else icon_dir.name
        tree(icon_dir, "icons/" + icons)
        manifest["icons"]["set"] = icons
    archive.writestr("theme.json", json.dumps(manifest, ensure_ascii=False, indent=2))
