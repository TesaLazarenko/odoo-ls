#!/bin/bash
# The new OLS03030 of Odoo 17.0 with Odoo 17 itself: Odoo 17 run from the sources (ODOO_SRC_ROOT/17.0) with the Python
# libraries of IMAGE (an Odoo 18 image, without its odoo package), test_new_api installed in a throwaway database, then
# the domain of the diagnostic searched (p18.py); throwaway containers, removed at the end.
set -u
HERE=$(cd "$(dirname "$0")" && pwd); OUT=${OUT:-$(mktemp -d)}; IMAGE=${IMAGE:-odoo-bot18:18.0}; mkdir -p "$OUT"
SRC=${ODOO_SRC_ROOT:-$HOME/odoo_linter/.odoo-src}/17.0; N=ols-real17
docker network create $N-net >/dev/null
docker run -d --rm --name $N-db --network $N-net -e POSTGRES_USER=odoo -e POSTGRES_PASSWORD=odoo -e POSTGRES_DB=postgres postgres:17 >/dev/null
for i in $(seq 1 60); do docker exec $N-db pg_isready -U odoo >/dev/null 2>&1 && break; sleep 1; done
PRE='mkdir -p /tmp/deps && for f in /usr/lib/python3/dist-packages/*; do [ "$(basename $f)" = odoo ] || ln -s $f /tmp/deps/; done; cd /src'
PY='import sys, runpy; sys.path = ["/src", "/tmp/deps"] + [p for p in sys.path if p and "dist-packages" not in p]; sys.argv = ["odoo-bin"] + sys.argv[1:]; runpy.run_path("/src/odoo-bin", run_name="__main__")'
DB="--db_host $N-db --db_user odoo --db_password odoo --addons-path=/src/addons,/src/odoo/addons"
docker run --rm --network $N-net -v "$SRC":/src:ro --entrypoint sh "$IMAGE" -c "$PRE && python3 -c '$PY' $DB -d p17 -i test_new_api --without-demo=all --stop-after-init --log-level=warn" > "$OUT/log-p17.txt" 2>&1
docker run --rm -i --network $N-net -v "$SRC":/src:ro --entrypoint sh "$IMAGE" -c "$PRE && python3 -c '$PY' shell $DB -d p17 --log-level=warn" < "$HERE/p18.py" 2>/dev/null | grep RESULT > "$OUT/result-odoo17-properties.txt"
docker rm -f $N-db >/dev/null; docker network rm $N-net >/dev/null
cat "$OUT/result-odoo17-properties.txt"
