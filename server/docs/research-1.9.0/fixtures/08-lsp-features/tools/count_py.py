"""Counts Python field-name string uses that odoo-ls does not resolve (mapped/filtered/sorted/grouped strings, read_group, lambdas)."""
import os, re, sys
PATS = {
 "mapped_str": r"\.mapped\(\s*['\"]",
 "filtered_str": r"\.filtered\(\s*['\"]",
 "sorted_str": r"\.sorted\(\s*(key\s*=\s*)?['\"]",
 "grouped_str": r"\.grouped\(\s*['\"]",
 "read_group": r"(_read_group|\.read_group)\(",
 "filtered_lambda": r"\.filtered\(\s*lambda",
 "sorted_lambda": r"\.sorted\(\s*(key\s*=\s*)?lambda",
 "mapped_lambda": r"\.mapped\(\s*lambda",
 "onchange": r"@api\.onchange\(",
 "with_context_default": r"\.with_context\(\s*default_",
}
for root in sys.argv[1:]:
    c = dict.fromkeys(PATS, 0)
    for dp, dn, fn in os.walk(root):
        dn[:] = [d for d in dn if d not in ("node_modules", ".git", "static")]
        for f in fn:
            if f.endswith(".py"):
                t = open(os.path.join(dp, f), errors="ignore").read()
                for k, p in PATS.items():
                    c[k] += len(re.findall(p, t))
    print(os.path.basename(root.rstrip("/")) or root, c)
