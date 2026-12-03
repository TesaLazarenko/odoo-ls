#!/bin/bash
# usage: hv.sh <odoo version> <first file> probes...
W=${W:-${OLS_SCRATCH:-/tmp/ols-research}/research/w01}
B=${B:?set B to the odoo_ls_server binary built from 94248334}
FX=$(cd "$(dirname "$0")/.." && pwd)
rm -rf $W/addons; mkdir -p $W/addons; cp -r $FX/tc_probe $W/addons/
mkdir -p $W/hws
printf '[[config]]\nname = "default"\nodoo_path = "%s"\naddons_paths = ["%s"]\npython_command = "%s"\n' \
  "$HOME/odoo_linter/.odoo-src/$1" "$W/addons" "${PY:-python3}" > $W/hws/odools.toml
v=$1; f=$2; shift 2
cd "$FX/../../../.."   # server/
XDG_CACHE_HOME=$W/xdg timeout 100 python3 -I $FX/tools/hover.py "$B" $W/hws $W/addons/tc_probe/$f "$@"
