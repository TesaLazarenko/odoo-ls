#!/bin/bash
# check.sh <out dir>: the verification steps of the decorator plan on its commit (74f93e74): builds before and after it
# (a temporary worktree), --parse of Odoo 18.0/20.0 with both (diagnostics, time, memory) and of the bot's rabbitmq
# module (OLS01007 on `controller_env(...)`, the `decorator` library). ODOO_SRC_ROOT as regression.sh; BOT_ADDONS: the
# bot's addons; PYTHON_COMMAND: the interpreter of the bot (its container).
set -u
HERE=$(cd "$(dirname "$0")" && pwd); OUT=$1; mkdir -p "$OUT"; REPO=$(cd "$HERE/../../../.." && pwd)
ROOT=${ODOO_SRC_ROOT:-$HOME/odoo_linter/.odoo-src}; A=${BOT_ADDONS:-$HOME/odoo_bot_18/addons}; PYC=${PYTHON_COMMAND:-docker exec -i odoo-bot18-odoo python3}
W=$OUT/worktree; git -C "$REPO" worktree add -q --detach "$W" 74f93e74^
for c in pre:74f93e74^ post:74f93e74; do tag=${c%%:*}
  (cd "$W" && git checkout -q --detach "${c#*:}" && cd server && CARGO_TARGET_DIR=$OUT/target cargo build --release > "$OUT/build-$tag.txt" 2>&1)
  cp "$OUT/target/release/odoo_ls_server" "$OUT/$tag"
done
git -C "$REPO" worktree remove --force "$W"; rm -rf "$OUT/target"
cd "$REPO/server"
for v in 18.0 20.0; do O=$ROOT/$v
  for tag in pre post pre post; do XDG_CACHE_HOME=$OUT/xdg-$tag /usr/bin/time -f "$v $tag %e s %M KB" -a -o "$OUT/time.txt" "$OUT/$tag" --parse -c "$O" -a "$O/addons" -t "$O" -o "$OUT/whole-$v-$tag.json" > /dev/null 2>&1; done
  python3 "$HERE/../tools/diff_full.py" "$OUT/whole-$v-pre.json" "$OUT/whole-$v-post.json" odoo-src > "$OUT/diff-$v.txt"; echo "$v pre -> post: $(tail -1 "$OUT/diff-$v.txt")"
done
cat "$OUT/time.txt"
O=$ROOT/18.0
for tag in pre post; do "$OUT/$tag" --parse -c "$O" -a "$O/addons" -a "$A" -t "$A/rabbitmq" --python-command "$PYC" -o "$OUT/rabbitmq-$tag.json" > /dev/null 2>&1
  echo "rabbitmq $tag: $(python3 -c "
import json
last = {e['uri']: e['diagnostics'] for e in json.load(open('$OUT/rabbitmq-$tag.json'))['events'] if e.get('type') == 'diagnostic'}
print([(u.split('/rabbitmq/')[-1], d['range']['start']['line'] + 1, d.get('code'), d['message']) for u, ds in last.items() if '/rabbitmq/' in u for d in ds])")"
done
