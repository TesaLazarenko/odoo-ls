#!/bin/bash
# The new diagnostics with Odoo itself (throwaway containers, removed at the end):
# - Odoo 18 (IMAGE): the domain of the new OLS03030 on test_new_api.message;
# - Odoo 19 from the sources (ODOO_SRC_ROOT/19.0, the Python libraries of IMAGE without its odoo package): html_editor
#   and http_routing as shipped, then with http_routing loaded after html_editor (a copy of it depending on html_editor).
set -u
HERE=$(cd "$(dirname "$0")" && pwd); OUT=${OUT:-$(mktemp -d)}; IMAGE=${IMAGE:-odoo-bot18:18.0}; mkdir -p "$OUT"
SRC19=${ODOO_SRC_ROOT:-$HOME/odoo_linter/.odoo-src}/19.0
docker network create ols-real-net >/dev/null
docker run -d --rm --name ols-real-db --network ols-real-net -e POSTGRES_USER=odoo -e POSTGRES_PASSWORD=odoo -e POSTGRES_DB=postgres postgres:17 >/dev/null
for i in $(seq 1 60); do docker exec ols-real-db pg_isready -U odoo >/dev/null 2>&1 && break; sleep 1; done
DB="--db_host ols-real-db --db_user odoo --db_password odoo"
docker run --rm --network ols-real-net --entrypoint odoo "$IMAGE" $DB -d p18 -i test_new_api --without-demo=all --stop-after-init --log-level=warn > "$OUT/log-p18.txt" 2>&1
docker run --rm -i --network ols-real-net --entrypoint odoo "$IMAGE" shell $DB -d p18 --log-level=warn < "$HERE/p18.py" 2>/dev/null | grep RESULT > "$OUT/result-odoo18-properties.txt"
rm -rf "$OUT/swap"; mkdir -p "$OUT/swap"; cp -r "$SRC19/addons/http_routing" "$OUT/swap/"
sed -i "s/'depends': \['web'\]/'depends': ['web', 'html_editor']/" "$OUT/swap/http_routing/__manifest__.py"
PRE='mkdir -p /tmp/deps && for f in /usr/lib/python3/dist-packages/*; do [ "$(basename $f)" = odoo ] || ln -s $f /tmp/deps/; done; cd /src19'
PY='import sys, runpy; sys.path = ["/src19", "/tmp/deps"] + [p for p in sys.path if p and "dist-packages" not in p]; sys.argv = ["odoo-bin"] + sys.argv[1:]; runpy.run_path("/src19/odoo-bin", run_name="__main__")'
for case in shipped:/src19/addons,/src19/odoo/addons reversed:/swap,/src19/addons,/src19/odoo/addons; do
  name=${case%%:*}; path=${case#*:}
  docker run --rm --network ols-real-net -v "$SRC19":/src19:ro -v "$OUT/swap":/swap:ro --entrypoint sh "$IMAGE" -c "$PRE && python3 -c '$PY' $DB --addons-path=$path -d h19$name -i html_editor,http_routing --without-demo=all --stop-after-init --log-level=warn" > "$OUT/log-h19-$name.txt" 2>&1
  docker run --rm -i --network ols-real-net -v "$SRC19":/src19:ro -v "$OUT/swap":/swap:ro --entrypoint sh "$IMAGE" -c "$PRE && python3 -c '$PY' shell $DB --addons-path=$path -d h19$name --log-level=warn" < "$HERE/h19.py" 2>/dev/null | grep RESULT > "$OUT/result-odoo19-html_editor-$name.txt"
done
docker rm -f ols-real-db >/dev/null; docker network rm ols-real-net >/dev/null
head "$OUT"/result-*.txt
