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
