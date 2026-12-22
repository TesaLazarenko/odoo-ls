#!/bin/bash
# The OLS05078 item of the ROADMAP (the module of an XML id given to env.ref() not in the dependencies) checked with Odoo's
# installer: the test modules of the server (server/tests/data/addons) in the addons path of Odoo 18 (IMAGE, throwaway
# containers), and for each check of tests/test_env_ref.py of module_for_diagnostics, whether installing
# module_for_diagnostics (with the module the check names) installs module_1, the module of 'module_1.xml_test_model'.
# OLS05078 is right where it does not.
set -u
LOG=${LOG:-$(mktemp)}   # the log of the Odoo shell, its RESULT lines printed
HERE=$(cd "$(dirname "$0")" && pwd); ADDONS=$(cd "$HERE/../../../tests/data/addons" && pwd); IMAGE=${IMAGE:-odoo-bot18:18.0}; N=ols-envref
docker network create $N-net >/dev/null
docker run -d --rm --name $N-db --network $N-net -e POSTGRES_USER=odoo -e POSTGRES_PASSWORD=odoo -e POSTGRES_DB=postgres postgres:17 >/dev/null
for i in $(seq 1 60); do docker exec $N-db pg_isready -U odoo >/dev/null 2>&1 && break; sleep 1; done
DB="--db_host $N-db --db_user odoo --db_password odoo --addons-path=/usr/lib/python3/dist-packages/odoo/addons,/fixtures"
# the database made with Odoo's own addons (some test modules of the server are broken on purpose), then the test modules listed
docker run --rm --network $N-net --entrypoint odoo "$IMAGE" ${DB%,/fixtures} -d envref -i base --without-demo=all --stop-after-init --log-level=warn > /dev/null 2>&1
cat <<'PY' | docker run --rm -i --network $N-net -v "$ADDONS":/fixtures:ro --entrypoint odoo "$IMAGE" shell $DB -d envref --log-level=warn > "$LOG" 2>&1; grep RESULT "$LOG"
Module = env['ir.module.module']
Module.update_list()
env.cr.commit()
known = set(Module.search([]).mapped('name'))
print('RESULT known:', {m: m in known for m in ('module_for_diagnostics', 'module_1', 'module_2', 'enterprise_only')})
for line, extra in ((10, None), (46, 'module_2'), (49, 'base'), (52, 'enterprise_only'), (20, 'module_1')):
    names = ['module_for_diagnostics'] + ([extra] if extra and extra in known else [])
    Module.search([('name', 'in', names)]).filtered(lambda m: m.state == 'uninstalled').button_install()
    installed = set(Module.search([('state', 'in', ['installed', 'to install', 'to upgrade'])]).mapped('name'))
    env.cr.rollback(); env.invalidate_all()
    print(f"RESULT test_env_ref.py:{line} installing {names}: module_1 installed {'module_1' in installed}")
PY
docker rm -f $N-db >/dev/null; docker network rm $N-net >/dev/null
# test_env_ref.py:41, `hasattr(self.env['res.partner'], 'x_field')`: no module of Odoo 18 nor of the test modules declares it,
# so the check proves nothing about module_1
ODOO=${ODOO_SRC_ROOT:-$HOME/odoo_linter/.odoo-src}/18.0
n=$(grep -rlE "^\s+x_field\s*=\s*fields\." "$ODOO/addons" "$ODOO/odoo/addons" "$ADDONS" --include=*.py 2>/dev/null | wc -l)
echo "RESULT test_env_ref.py:41 modules declaring a field x_field: $n"
