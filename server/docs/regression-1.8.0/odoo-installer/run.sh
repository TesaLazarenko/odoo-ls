#!/bin/bash
# What Odoo's own installer installs for some module sets (throwaway containers: postgres:17 and an Odoo 18 image,
# own network, removed at the end), compared with predict.py (the closure rule of the server) on the image's manifests.
# IMAGE: an Odoo 18 image (default odoo-bot18:18.0). ADDONS: the image's addons folder copied on this machine.
set -u
HERE=$(cd "$(dirname "$0")" && pwd); OUT=${OUT:-$(mktemp -d)}; IMAGE=${IMAGE:-odoo-bot18:18.0}; mkdir -p "$OUT"
docker network create ols-verify-net >/dev/null
docker run -d --rm --name ols-verify-db --network ols-verify-net -e POSTGRES_USER=odoo -e POSTGRES_PASSWORD=odoo -e POSTGRES_DB=postgres postgres:17 >/dev/null
for i in $(seq 1 60); do docker exec ols-verify-db pg_isready -U odoo >/dev/null 2>&1 && break; sleep 1; done
run() {
  docker run --rm --network ols-verify-net --entrypoint odoo "$IMAGE" --db_host ols-verify-db --db_user odoo --db_password odoo \
    -d "$1" -i "$2" --without-demo=all --stop-after-init --log-level=warn > "$OUT/log-$1.txt" 2>&1
  docker exec ols-verify-db psql -U odoo -d "$1" -Atc "select name from ir_module_module where state='installed' order by name" > "$OUT/installed-$1.txt"
  [ -n "${ADDONS:-}" ] && python3 "$HERE/predict.py" "$ADDONS" "$2" > "$OUT/pred-$1.txt" && \
    echo "$1 ($2): odoo $(wc -l < "$OUT/installed-$1.txt"), predicted $(wc -l < "$OUT/pred-$1.txt"), differences: $(comm -3 "$OUT/installed-$1.txt" "$OUT/pred-$1.txt" | wc -l)"
}
run v_account account
run v_dropship stock_dropshipping,project
run v_poseventsale pos_event_sale
run v_crm crm
run v_pwdsignup auth_password_policy_signup
docker rm -f ols-verify-db >/dev/null; docker network rm ols-verify-net >/dev/null
