#!/bin/bash
# --parse with the interpreter of a running container (a throwaway one of IMAGE, with a named volume on sys.path):
# a package added to the image layer is found through `docker diff`, one added to the volume through the listing of
# the volume (`docker diff` lists nothing for it); the next start uses the cache. SERVER_BIN: the binary to run.
set -u
HERE=$(cd "$(dirname "$0")" && pwd); OUT=${OUT:-$(mktemp -d)}; IMAGE=${IMAGE:-odoo-bot18:18.0}; mkdir -p "$OUT"
ODOO=${ODOO_SRC_ROOT:-$HOME/odoo_linter/.odoo-src}/18.0
BIN=${SERVER_BIN:?the server binary}; SERVER=$(cd "$HERE/../../.." && pwd)
A=$OUT/addons/ctr_mod; mkdir -p $A/models
printf "{'name': 'ctr_mod', 'depends': ['base'], 'license': 'LGPL-3'}\n" > $A/__manifest__.py
echo "from . import models" > $A/__init__.py; echo "from . import m" > $A/models/__init__.py
printf "import layer_pkg_ols\nimport volume_pkg_ols\nfrom odoo import models\n\n\nclass M(models.Model):\n    _name = 'ctr.m'\n    _description = 'm'\n" > $A/models/m.py
docker run -d --name ols-copies-ctr -v ols-copies-vol:/opt/volsite -e PYTHONPATH=/opt/volsite --entrypoint sleep "$IMAGE" infinity >/dev/null
parse() {
  (cd "$SERVER" && XDG_CACHE_HOME=$OUT/xdg "$BIN" --parse -c "$ODOO" -a "$OUT/addons" -t "$OUT/addons" --python-command "docker exec -i ols-copies-ctr python3" -o "$OUT/out-$1.json" > /dev/null 2>&1)
  python3 -c "import json; d=json.load(open('$OUT/out-$1.json')); print('$1:', sorted(x['message'] for e in d['events'] if e.get('type')=='diagnostic' for x in e['diagnostics']))"
}
parse "1 cold start"
docker exec -u root ols-copies-ctr sh -c "mkdir -p /opt/volsite/volume_pkg_ols && touch /opt/volsite/volume_pkg_ols/__init__.py"
echo "docker diff lines about the volume package: $(docker diff ols-copies-ctr | grep -c volume_pkg_ols)"
parse "2 after a package in the volume"
docker exec -u root ols-copies-ctr sh -c "mkdir -p /usr/lib/python3/dist-packages/layer_pkg_ols && touch /usr/lib/python3/dist-packages/layer_pkg_ols/__init__.py"
parse "3 after a package in the image layer"
parse "4 next start"
docker rm -f ols-copies-ctr >/dev/null; docker volume rm ols-copies-vol >/dev/null
