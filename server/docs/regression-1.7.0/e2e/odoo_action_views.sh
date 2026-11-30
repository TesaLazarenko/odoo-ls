#!/bin/bash
# The field `views` of ir.actions.act_window, which the web client receives as `action.views` and spreads
# (`[...action.views.map(...)]`, web/static/src/webclient/actions/action_service.js): a list on Odoo 18 (IMAGE), so an
# array in the client. Throwaway containers, removed at the end.
set -u
IMAGE=${IMAGE:-odoo-bot18:18.0}; N=ols-views
docker network create $N-net >/dev/null
docker run -d --rm --name $N-db --network $N-net -e POSTGRES_USER=odoo -e POSTGRES_PASSWORD=odoo -e POSTGRES_DB=postgres postgres:17 >/dev/null
for i in $(seq 1 60); do docker exec $N-db pg_isready -U odoo >/dev/null 2>&1 && break; sleep 1; done
DB="--db_host $N-db --db_user odoo --db_password odoo"
docker run --rm --network $N-net --entrypoint odoo "$IMAGE" $DB -d v18 -i base --without-demo=all --stop-after-init --log-level=warn > /dev/null 2>&1
echo "import json
actions = env['ir.actions.act_window'].search([], limit=200)
data = [a._get_action_dict() if hasattr(a, '_get_action_dict') else a.read(['views'])[0] for a in actions]
kinds = sorted({type(d['views']).__name__ for d in data})
print('RESULT', len(data), 'window actions, views of type', kinds, ', as JSON:', sorted({type(json.loads(json.dumps(d['views']))).__name__ for d in data}))" | docker run --rm -i --network $N-net --entrypoint odoo "$IMAGE" shell $DB -d v18 --log-level=warn 2>/dev/null | grep RESULT
docker rm -f $N-db >/dev/null; docker network rm $N-net >/dev/null
