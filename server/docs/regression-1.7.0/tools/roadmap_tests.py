# roadmap_tests.py <ROADMAP.md> <server dir> <test output>... : every item marked [x] (or ✅ heading) of the ROADMAP, the
# tests it names, and whether each ran and passed in every test output given (`cargo test` outputs): a test function
# is either reported itself (`test <path>::<name> ... ok`) or called by a runner (`&<name>,` in a runner list of
# tests/*/main.rs) that is.
import os, re, sys
roadmap, server, outputs = sys.argv[1], sys.argv[2], sys.argv[3:]
text = open(roadmap).read()
# the items: list entries `- [x]` with their continuation lines, and the sections `### N. ✅` up to the next heading
items = []
for m in re.finditer(r"^- \[x\] (.*?)(?=^- \[|^#|^\*\*Готово|\Z)", text, re.M | re.S): items.append(m.group(1))
for m in re.finditer(r"^### (\d+\. ✅.*?)(?=^##|\Z)", text, re.M | re.S): items.append(m.group(1))
# the test functions of the server and the runners calling them
# a test is a function under #[test] (a unit test of src/ or an integration test) or one a runner calls: the
# runners of tests/*/main.rs are #[test] functions listing `&module::name` (`build_once_run_isolated`, ...)
fns, runner_of = set(), {}
for dp, _, fs in os.walk(server):
    if '/target' in dp: continue
    for f in fs:
        if not f.endswith('.rs'): continue
        src = open(os.path.join(dp, f), errors='ignore').read()
        fns.update(re.findall(r"#\[test\]\s*(?:#\[[^\]]*\]\s*)*(?:pub )?fn (\w+)\s*\(", src))
        for runner in re.finditer(r"#\[test\]\s*(?:#\[[^\]]*\]\s*)*fn (\w+)\s*\(\)\s*\{(.*?)\n\}", src, re.S):
            # the list of tests a runner calls: `&[&module::name, &other, &|mut s| name(&mut s), ...]`
            body = runner.group(2)
            for start in [m.end() for m in re.finditer(r"&\[", body)]:
                depth, end = 1, start
                while end < len(body) and depth:
                    depth += {'[': 1, ']': -1}.get(body[end], 0); end += 1
                listed = body[start:end - 1]
                for called in re.findall(r"&(?:\w+::)*(\w+)\s*,", listed) + re.findall(r"\|[^|]*\|\s*(?:\w+::)*(\w+)\(", listed):
                    runner_of[called] = runner.group(1); fns.add(called)
results = [open(o).read() for o in outputs]
def passed(name):
    for out in results:
        target = name if re.search(rf"^test (\S+::)?{name} \.\.\. ok$", out, re.M) else runner_of.get(name)
        if not target or not re.search(rf"^test (\S+::)?{target} \.\.\. ok$", out, re.M): return False
    return True
rows, bad = [], 0
for item in items:
    title = re.sub(r"\s+", " ", item.split('\n')[0])[:90]
    names = sorted({n for n in re.findall(r"`([\w:]+)`", item) for n in [n.split('::')[-1]] if n in fns})
    tests = [n for n in names if passed(n)]
    ok = bool(tests) and len(tests) == len(names)
    bad += not ok
    rows.append(f"{'OK' if ok else '??'} | {title} | " + ', '.join(f"{n}{'' if passed(n) else ' (NOT PASSED)'}" for n in names))
print('\n'.join(rows))
print(f"# items: {len(items)}, every named test passed in all {len(outputs)} runs: {len(items) - bad}, not: {bad}")
