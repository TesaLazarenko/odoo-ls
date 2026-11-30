#!/bin/bash
# The server over stdio (lsp_container_client.py) with the interpreter of a running container (a throwaway one of
# IMAGE): the LSP features with a client sending the 3.17 capabilities, then three starts from the cached copies of
# the container: nothing changed (no restart asked), a package added in the container ($Odoo/restartNeeded), the
# start after it (the copies made again, no restart asked). SERVER_BIN: the binary to run.
set -u
HERE=$(cd "$(dirname "$0")" && pwd); OUT=${OUT:-$(mktemp -d)}; IMAGE=${IMAGE:-odoo-bot18:18.0}; mkdir -p "$OUT"
ODOO=${ODOO_SRC_ROOT:-$HOME/odoo_linter/.odoo-src}/18.0
BIN=${SERVER_BIN:?the server binary}; SERVER=$(cd "$HERE/../../.." && pwd); WS=$OUT/ws
A=$WS/addons/lsp_mod; mkdir -p $A/models
printf "{'name': 'lsp_mod', 'depends': ['base'], 'license': 'LGPL-3'}\n" > $A/__manifest__.py
echo "from . import models" > $A/__init__.py; echo "from . import m" > $A/models/__init__.py
printf "import missing_mod_ols\nfrom odoo import models\n\n\nclass M(models.Model):\n    _name = 'lsp.m'\n    _description = 'm'\n\n    def f(self):\n        x=[1,2]\n        return x\n" > $A/models/m.py
printf '[[config]]\nname = "default"\nodoo_path = "%s"\naddons_paths = ["%s"]\npython_command = "docker exec -i ols-lsp-ctr python3"\n' "$ODOO" "$WS/addons" > $WS/odools.toml
docker run -d --name ols-lsp-ctr --entrypoint sleep "$IMAGE" infinity >/dev/null
run() { echo "== $1"; (cd "$SERVER" && XDG_CACHE_HOME=$OUT/xdg python3 "$HERE/lsp_container_client.py" "$BIN" "$WS" "$1"); }
copies() { for d in "$OUT"/xdg/odoo-ls/python-env/images/*; do echo "copies: $(basename "$d" | cut -c1-12)...$(basename "$d" | cut -c65-), added_pkg_ols in them: $([ -d "$d/fs/usr/lib/python3/dist-packages/added_pkg_ols" ] && echo yes || echo no)"; done; }
run features
copies
run restart-none
docker exec -u root ols-lsp-ctr sh -c "mkdir -p /usr/lib/python3/dist-packages/added_pkg_ols && touch /usr/lib/python3/dist-packages/added_pkg_ols/__init__.py"
run restart-expected
run restart-none
copies
docker rm -f ols-lsp-ctr >/dev/null
