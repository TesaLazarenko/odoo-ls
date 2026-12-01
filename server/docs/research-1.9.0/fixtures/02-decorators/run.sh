#!/bin/bash
# Runs the server (CLI --parse) on the fixture module dec_probe and prints every marked line (`# L<n>`)
# with the diagnostics given there. Usage: run.sh <odoo-version: 17.0|18.0|19.0|20.0>
# B: server binary built from HEAD; W: a scratch folder; P: the Python interpreter (the fixture library
# fixtures/02-decorators/lib is put on its PYTHONPATH, as a library without stubs).
set -e
FX=$(cd "$(dirname "$0")" && pwd)
B=${B:?set B to the odoo_ls_server binary}
W=${W:?set W to a scratch folder}
P=${P:-/usr/bin/python3}
V=${1:-18.0}
O=${ODOO_SRC:-$HOME/odoo_linter/.odoo-src}/$V
rm -rf "$W/addons"; mkdir -p "$W/addons" "$W/pyext"; cp -r "$FX/addons/"* "$W/addons/"
printf '#!/bin/sh\nPYTHONPATH=%s exec %s "$@"\n' "$FX/lib" "$P" > "$W/pyext/python"; chmod +x "$W/pyext/python"
cd "$FX/../../../.."   # server/: typeshed
XDG_CACHE_HOME=$W/xdg timeout 600 "$B" -p -c "$O" -a "$O/addons" -a "$W/addons" -t "$W/addons" -o "$W/out-$V.json" \
   --python "$W/pyext/python" --log-level error >/dev/null 2>&1 || true
python3 -I "$FX/show.py" "$W" "$V" "$FX/addons/dec_probe"
