#!/bin/bash
# An override with super() of a method defined in a module it does not depend on, on Odoo's registry (IMAGE, an Odoo
# 18 image; throwaway containers): the result depends on which module is loaded last (load_order_addons/). With
# SERVER_BIN, the diagnostics the server gives on these modules (--parse with the Odoo 18 sources).
set -u
HERE=$(cd "$(dirname "$0")" && pwd); IMAGE=${IMAGE:-odoo-bot18:18.0}; ADD=$HERE/load_order_addons
docker network create ols-mro-net >/dev/null
docker run -d --rm --name ols-mro-db --network ols-mro-net -e POSTGRES_USER=odoo -e POSTGRES_PASSWORD=odoo -e POSTGRES_DB=postgres postgres:17 >/dev/null
for i in $(seq 1 60); do docker exec ols-mro-db pg_isready -U odoo >/dev/null 2>&1 && break; sleep 1; done
for c in m1:aa_over,zz_base m2:zz_over,aa_base m3:dd_over_dep,zz_base; do
  db=${c%%:*}; mods=${c#*:}
  docker run --rm --network ols-mro-net -v "$ADD":/mnt/ols:ro --entrypoint odoo "$IMAGE" --db_host ols-mro-db --db_user odoo --db_password odoo --addons-path=/usr/lib/python3/dist-packages/odoo/addons,/mnt/ols -d $db -i $mods --without-demo=all --stop-after-init --log-level=warn > /dev/null 2>&1
  echo "$mods -> $(echo "print('RESULT', env['res.partner']._ols_names())" | docker run --rm -i --network ols-mro-net -v "$ADD":/mnt/ols:ro --entrypoint odoo "$IMAGE" shell --db_host ols-mro-db --db_user odoo --db_password odoo --addons-path=/usr/lib/python3/dist-packages/odoo/addons,/mnt/ols -d $db --log-level=warn 2>/dev/null | grep RESULT)"
done
docker rm -f ols-mro-db >/dev/null; docker network rm ols-mro-net >/dev/null
if [ -n "${SERVER_BIN:-}" ]; then
  ODOO=${ODOO_SRC_ROOT:-$HOME/odoo_linter/.odoo-src}/18.0; OUT=${OUT:-$(mktemp -d)}; mkdir -p "$OUT"
  (cd "$HERE/../../.." && "$SERVER_BIN" --parse -c "$ODOO" -a "$ADD" -t "$ADD" -o "$OUT/load_order.json" > /dev/null 2>&1)
  python3 -c "
import json, os, urllib.parse
d = json.load(open('$OUT/load_order.json'))
found = {os.path.relpath(urllib.parse.unquote(e['uri'][7:]), '$ADD'): [x['code'] for x in e['diagnostics']] for e in d['events'] if e.get('type') == 'diagnostic' and e['diagnostics']}
for m in ('aa_over', 'zz_over', 'dd_over_dep'):
    print('server', m, '->', found.get(m + '/models/partner.py', []))
"
fi
