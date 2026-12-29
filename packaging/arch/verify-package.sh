#!/usr/bin/env bash
set -euo pipefail
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
bsdtar -xf "$1" -C "$root"
base=$root/usr/lib/uwu-os
test -x "$root/usr/lib/systemd/system-sleep/uwu-cooling-revoke"
rc=0
env -u PKEXEC_UID "$base/uwu-cooling-manual" invalid 0 || rc=$?
test "$rc" = 75
for program in power-apply cooling-apply cooling-manual cooling-curves cooling-worker session system-monitor files file-chooser settings terminal viewer screenshot sudo-askpass polkit-agent lock-auth; do
    test -x "$base/uwu-$program"
done
for item in lib/systemd/system-sleep/uwu-cooling-revoke lib/systemd/system/{multi-user.target.wants/uwu-cooling-load,sleep.target.wants/uwu-cooling-resume}.service share/polkit-1/actions/org.uwuos.power.policy lib/systemd/system/uwu-cooling@.service share/polkit-1/actions/org.uwuos.cooling.policy share/libalpm/hooks/uwu-cooling.hook lib/pam.d/uwu-session-lock share/dbus-1/services/org.freedesktop.impl.portal.desktop.uwu.service share/wayland-sessions/uwu-os.desktop share/applications/org.uwuos.{Viewer,SystemMonitor,Screenshot,Terminal}.desktop share/uwu-os/Design/Packages/{PinkPie,BlueSea,DarkOcean,ShadowPink}.uwutheme; do
    test -s "$root/usr/$item"
done
python - "$base" <<'PY'
from ctypes import CDLL
from pathlib import Path
import sys
from xml.etree import ElementTree
lib = Path(sys.argv[1])
policy = ElementTree.parse(lib.parents[1] / 'share/polkit-1/actions/org.uwuos.cooling.policy')
for name, permission in [('manual', 'yes'), ('apply', 'auth_admin')]:
    action = policy.find(f"./action[@id='org.uwuos.cooling.{name}']")
    assert action.findtext('defaults/allow_active') == permission
    assert action.findtext('defaults/allow_any') == 'no'
    assert action.findtext('defaults/allow_inactive') == 'no'
    assert action.findtext("annotate[@key='org.freedesktop.policykit.exec.path']") == f"/usr/lib/uwu-os/uwu-cooling-{name}"
CDLL(str(lib / "libuwu-gtk-theme.so"))
mesh = CDLL(str(lib / "libuwu-viewer-mesh.so"))
for name in "load free triangles textures clip upload release draw".split():
    getattr(mesh, "mesh_" + name)
PY
"$base/uwu-session" --version | grep -F -- "($2)"
