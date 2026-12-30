"""Check an unpacked build: it starts, finds its stubs and reports the planted errors, and only those.

Usage: python smoke.py <folder of the build> <Odoo sources>
"""
import json
import subprocess
import sys
import tempfile
from pathlib import Path

MODEL = """from odoo import fields, models


class SmokePartner(models.Model):
    _inherit = "res.partner"

    smoke_name = fields.Char()

    def smoke(self):
        self.smoke_name.upper()
        self.env["no.such.model"].search([])
        "".no_such_method()
"""


def main():
    dist, odoo = (Path(arg).resolve() for arg in sys.argv[1:3])
    server = dist / ("odoo_ls_server.exe" if sys.platform == "win32" else "odoo_ls_server")
    print(subprocess.run([server, "--version"], check=True, capture_output=True, text=True, timeout=60).stdout.strip())
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        addons, logs, output = root / "addons", root / "logs", root / "output.json"
        module = addons / "smoke"
        module.mkdir(parents=True)
        logs.mkdir()
        (module / "__manifest__.py").write_text(
            '{"name": "smoke", "version": "1.0", "author": "x", "license": "LGPL-3", "depends": ["base"]}\n'
        )
        (module / "__init__.py").write_text("from . import models\n")
        (module / "models.py").write_text(MODEL)
        run = subprocess.run(
            [server, "--parse", "-c", odoo, "-a", addons, "-t", addons, "--python", sys.executable,
             "-o", output, "--logs-directory", logs, "--color", "never"],
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600,
        )
        if run.returncode or not output.exists():
            sys.exit(f"the server failed, code {run.returncode}\n{run.stdout[-3000:]}\n{run.stderr[-3000:]}")
        events = json.loads(output.read_text(encoding="utf-8"))["events"]
    found = [
        (event["uri"].rsplit("/", 1)[-1], diag["range"]["start"]["line"] + 1, diag.get("code"), diag["message"])
        for event in events if event["type"] == "diagnostic" for diag in event["diagnostics"]
    ]
    print(*found, sep="\n")
    # line 11: a model that does not exist (needs Odoo); line 12: a method that str does not have (needs typeshed)
    if sorted({item[:2] for item in found}) != [("models.py", 11), ("models.py", 12)]:
        sys.exit("expected reports in models.py at lines 11 and 12 only")


if __name__ == "__main__":
    main()
