#!/bin/bash
# usage: run.sh <server binary> <odoo version> <python>   (cwd: server/, for typeshed)
F=$(cd "$(dirname "$0")" && pwd)
B=$1; V=${2:-18.0}; PY=${3:-python3}
O=$HOME/odoo_linter/.odoo-src/$V
T=$(mktemp -d)
XDG_CACHE_HOME=$T/xdg timeout 600 "$B" -p -c "$O" -a "$O/addons" -a "$F" -t "$F" -o "$T/out.json" --python "$PY" --log-level error >/dev/null 2>&1
python3 "$F/tools/show.py" "$T/out.json" "$F"
rm -rf "$T"
