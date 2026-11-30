#!/bin/bash
# regression.sh <base binary> <new binary> [out dir]: --parse of Odoo 18.0/19.0/20.0 (whole, Odoo tracked) with both
# binaries, the differences (diff_full.py, A = base, B = new) and their classification (verify_all.py, details-*.txt).
# ODOO_SRC_ROOT: the folder of the Odoo checkouts named 18.0, 19.0, 20.0 (default ~/odoo_linter/.odoo-src); VERSIONS: others
# (`VERSIONS=17.0`, the held-out check).
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
BASE=$1; NEW=$2; OUT=${3:-$(mktemp -d)}; mkdir -p "$OUT"
ROOT=${ODOO_SRC_ROOT:-$HOME/odoo_linter/.odoo-src}
SERVER=$(cd "$HERE/../../.." && pwd)
cd "$SERVER"   # typeshed next to the working directory
for v in ${VERSIONS:-18.0 19.0 20.0}; do
  O=$ROOT/$v
  for which in base new; do
    BIN=$BASE; [ $which = new ] && BIN=$NEW
    XDG_CACHE_HOME=$OUT/xdg-$which /usr/bin/time -f "$v $which %e s %M KB" -a -o "$OUT/time.txt" \
      "$BIN" --parse -c "$O" -a "$O/addons" -t "$O" -o "$OUT/whole-$v-$which.json" > /dev/null 2>&1
  done
  python3 "$HERE/diff_full.py" "$OUT/whole-$v-base.json" "$OUT/whole-$v-new.json" odoo-src > "$OUT/diff-$v.txt" || true
  echo "$v: $(tail -1 "$OUT/diff-$v.txt")"
  python3 "$HERE/verify_all.py" "$v" "$OUT/diff-$v.txt" "$OUT/details-$v.txt" | tail -1
done
echo "out: $OUT"
