# Container types built from values: comprehensions, generator expressions, literals, `*rest`, unions of names.
from typing import Iterator, TypeAlias


class Item:
    pass


class Holder:
    def rows(self) -> list[dict[str, int]]:
        return []

    def items(self) -> list[Item]:
        return []

    def mapping(self) -> dict[str, list[tuple[int, str]]]:
        return {}

    def stream(self) -> Iterator[tuple[str, float]]:
        yield ("a", 1.0)

    def inferred(self):
        return [r for r in self.rows()]


h = Holder()
comp = [r for r in h.rows()]
keys = [k for r in h.rows() for k in r]
vals = [r["x"] for r in h.rows()]
pairs = [(k, v) for r in h.rows() for k, v in r.items()]
dcomp = {k: v for k, v in h.mapping().items()}
setc = {t[1] for lst in h.mapping().values() for t in lst}
gen = (r for r in h.items())
nested = [[v for v in r.values()] for r in h.rows()]
names = [name for name, _score in h.stream()]
inferred = h.inferred()
from_comp = comp[0]
for loop_item in gen:
    loop_value = loop_item
lit_list = [1, 2]
lit_mixed = [1, "a"]
lit_tuple = ("a", 1)
lit_dict = {"a": 1}
lit_set = {1.0}
lit_nested = {"x": {"y": [1, 2]}}
lit_unpacked = {**lit_dict, "b": 1.0}
deep = lit_nested["x"]["y"][0]
empty_or = h.rows() or []
empty_if = h.rows() if h else []
as_tuple = tuple(h.items())
tuple_item = as_tuple[3]
head, *rest = h.rows()
rest_value = rest
rev = list(reversed(h.items()))
total = sum(r["a"] for r in h.rows())
classes = [Item, Holder]
Union2 = int | Item
Alias3: TypeAlias = int | Item


def use(u: Union2, a: Alias3, p):
    u_value = u
    a_value = a
    unknown_items = [x for x in p]
    return u_value, a_value, unknown_items


# Item types of a literal leave a function only in a literal written in the exit itself (`return {...}`): the code
# may have changed the literal (`res['b'] = 'x'`).
import re


def lit_changed():
    res = {"a": 1}
    res["b"] = "x"
    return res


def lit_direct():
    return {"a": 1}


def lit_choices():
    return [("a", "A")]


def lit_nested_changed():
    ctx = {"k": ["v"]}
    ctx["other"] = 1
    return {"type": "x", "context": ctx}


def lit_reads_local():
    row = {"id": 1}
    return {"id": row["id"]}


def lit_pair():
    row = {"id": 1}
    return row, 1


def lit_spread():
    row = {"id": 1}
    return {**row, "x": 1}


def lit_get():
    row = {"id": 1}
    return row.get("id")


def lit_get_many(ks):
    row = {"id": 1}
    return [row.get(k) for k in ks]


def lit_comp(items):
    return [{"id": 1} for _i in items]


def lit_yield():
    row = {"a": 1}
    row["b"] = "x"
    yield row


def lit_yield_direct():
    yield {"a": 1}


def lit_lambdas():
    row = {"a": 1}
    get_row = lambda: row
    lam_out = get_row()
    direct = lambda: {"a": 1}
    lam_direct = direct()
    lit_local_kept = {"a": 1}
    return lam_out, lam_direct, lit_local_kept


def read_format(records: list[int]):
    data = [(r, {"id": 1}) for r in records]
    for _r, row in data:
        row["name"] = "x"
    result = [row for _r, row in data]
    return result


def read_format_direct(records: list[int]):
    data = [(r, {"id": 1}) for r in records]
    for _r, row in data:
        row["name"] = "x"
    return [row for _r, row in data]


def merge_first(cs):
    row = {"n": 1}
    return [row["n"] if c else 1 for c in cs]


def merge_second(cs):
    row = {"n": 1}
    return [1 if c else row["n"] for c in cs]


def match_groups(m: re.Match[str]):
    return m.groups()


lit_changed_out = lit_changed()
lit_direct_out = lit_direct()
lit_choices_out = lit_choices()
lit_nested_out = lit_nested_changed()
lit_reads_out = lit_reads_local()
lit_pair_out = lit_pair()
lit_spread_out = lit_spread()
lit_get_out = lit_get()
lit_get_many_out = lit_get_many([])
lit_comp_out = lit_comp([])
lit_yield_out = lit_yield()
lit_yield_direct_out = lit_yield_direct()
read_format_out = read_format([])
read_format_item = read_format([])[0]["x"]
read_format_direct_out = read_format_direct([])
merge_first_out = merge_first([])
merge_second_out = merge_second([])
match_groups_out = match_groups(re.match("a", "a"))
