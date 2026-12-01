#!/usr/bin/env bash
# Research 08: LSP features by file type and TODOs. Copies the fixture to a temporary directory $T (the server
# writes logs and caches there), creates the symlinks and odools.toml, then runs the probes.
#   B=<odoo-ls binary> PY=<python of the modules> O=<Odoo 18 sources> T=<work dir> ./run.sh [run1 run3 ...]
set -eu
F=$(cd "$(dirname "$0")" && pwd)
: "${B:?set B to the odoo_ls_server binary built from 94248334}"
: "${PY:=python3}"
: "${O:=$HOME/odoo_linter/.odoo-src/18.0}"
: "${T:=$(mktemp -d)}"
TS=${TSSERVER:-tsserver}
rm -rf "$T/ws" "$T/addons" "$T/ext" "$T/lnonly"; mkdir -p "$T/ext" "$T/lnonly"
cp -r "$F/ws" "$F/addons" "$T/"
# symlinks for the import completion probe (import_resolver.rs:625)
echo "ZZ = 1" > "$T/ext/zz_linked.py"; mkdir -p "$T/ext/zz_linkpkg"; : > "$T/ext/zz_linkpkg/__init__.py"
ln -sfn "$T/ext/zz_linked.py" "$T/ws/w08_lsp/models/zz_linked.py"; ln -sfn "$T/ext/zz_linkpkg" "$T/ws/w08_lsp/models/zz_linkpkg"
cat > "$T/ws/odools.toml" <<TOML
[[config]]
name = "default"
odoo_path = "$O"
addons_paths = ["$O/addons", "$T/ws"]
python_path = "$PY"
tsserver_command = "$TS"
TOML
export B W08="$T"
cd /home/whoami/odoo-ls/server   # typeshed is looked up from here
RUNS=${*:-run1 run2 run3 run4 run5 run6 run8 run9 run10 run11 run12}
for r in $RUNS; do echo "=== $r"; timeout 600 python3 "$F/tools/$r.py" 2>&1; done
# CLI part: the TODO probes (diagnostics only)
echo "=== cli w08_todo"
XDG_CACHE_HOME=$T/xdg timeout 600 "$B" -p -c "$O" -a "$O/addons" -a "$T/addons" -t "$T/addons" -o "$T/out.json" --python "$PY" --log-level warn > "$T/cli.log" 2>&1
python3 -c "
import json,sys;last={}
for e in json.load(open('$T/out.json'))['events']:
    if e.get('type')=='diagnostic' and '$T/addons' in e['uri']: last[e['uri']]=e['diagnostics']
for u,ds in sorted(last.items()):
    for x in ds: print(u.split('addons/')[-1], x['range']['start']['line']+1, x.get('code'), x['message'][:110])"
grep -c "Found cyclic evaluation" "$T/cli.log" | sed 's/^/cyclic-evaluation warnings: /'
