#!/bin/bash
# odoo_facts.sh <version> <requests.json> <out dir>: Odoo <version> run from the sources (ODOO_SRC_ROOT/<version>) with
# the Python libraries of IMAGE (an Odoo 18 image, without its odoo package), throwaway containers: answers the
# requests of strict_guards.py (REQUESTS_OUT) with odoo_facts.py: facts-classes.json, facts-closures.json, facts-xids.json.
# EXTRA_DEPS: a folder of Python packages the version needs and the image lacks (Odoo 20: h11 0.16), first on sys.path.
# The XML ids are looked up in a database with the demo data, as the tests that use them run.
set -u
HERE=$(cd "$(dirname "$0")" && pwd); V=$1; REQ=$2; OUT=$3; IMAGE=${IMAGE:-odoo-bot18:18.0}
SRC=${ODOO_SRC_ROOT:-$HOME/odoo_linter/.odoo-src}/$V; N=ols-facts-${V%%.*}; EXTRA=${EXTRA_DEPS:-$OUT/no-extra}; mkdir -p "$EXTRA"
mkdir -p "$OUT"; chmod 777 "$OUT"; cp "$REQ" "$OUT/requests.json"; cp "$HERE/odoo_facts.py" "$OUT/odoo_facts.py"; chmod 644 "$OUT"/*.json "$OUT"/*.py
docker network create $N-net >/dev/null
docker run -d --rm --name $N-db --network $N-net -e POSTGRES_USER=odoo -e POSTGRES_PASSWORD=odoo -e POSTGRES_DB=postgres postgres:17 >/dev/null
for i in $(seq 1 60); do docker exec $N-db pg_isready -U odoo >/dev/null 2>&1 && break; sleep 1; done
PRE='mkdir -p /tmp/deps && for f in /usr/lib/python3/dist-packages/*; do [ "$(basename $f)" = odoo ] || ln -s $f /tmp/deps/; done; cd /src'
PY='import sys, runpy; sys.path = ["/src", "/extra", "/tmp/deps"] + [p for p in sys.path if p and "dist-packages" not in p]; sys.argv = ["odoo-bin"] + sys.argv[1:]; runpy.run_path("/src/odoo-bin", run_name="__main__")'
DB="--db_host $N-db --db_user odoo --db_password odoo --addons-path=/src/addons,/src/odoo/addons"
odoo() { local mode=$1; shift; docker run --rm -i --network $N-net -v "$SRC":/src:ro -v "$EXTRA":/extra:ro -v "$OUT":/work -e FACTS_MODE=$mode --entrypoint sh "$IMAGE" -c "$PRE && python3 -c '$PY' $*"; }
docker run --rm -v "$SRC":/src:ro -v "$EXTRA":/extra:ro -v "$OUT":/work -e FACTS_MODE=classes --entrypoint sh "$IMAGE" -c "$PRE && python3 /work/odoo_facts.py" > "$OUT/log-classes.txt" 2>&1
odoo init $DB -d facts_base -i base --without-demo=all --stop-after-init --log-level=warn > "$OUT/log-base.txt" 2>&1
odoo closures shell $DB -d facts_base --log-level=warn < "$OUT/odoo_facts.py" > "$OUT/log-closures.txt" 2>&1
XM=$(python3 -c "import json; print(','.join(sorted({x.split('.')[0] for x in json.load(open('$REQ'))['xids']})))")
DEMO=""; [ "${V%%.*}" -ge 19 ] && DEMO="--with-demo"
odoo init $DB -d facts_xid -i "$XM" $DEMO --stop-after-init --log-level=warn > "$OUT/log-xid.txt" 2>&1
odoo xids shell $DB -d facts_xid --log-level=warn < "$OUT/odoo_facts.py" > "$OUT/log-xids.txt" 2>&1
docker rm -f $N-db >/dev/null; docker network rm $N-net >/dev/null
grep -h RESULT "$OUT"/log-classes.txt "$OUT"/log-closures.txt "$OUT"/log-xids.txt
