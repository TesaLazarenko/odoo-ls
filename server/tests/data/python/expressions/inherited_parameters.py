"""A parameter without annotation of an override has the type the overridden method declares."""
from typing import Any, TypeVar, overload

from typing_extensions import Self

T = TypeVar("T")


class Item:
    pass


class Base:
    def write(self, vals: dict[str, int]):
        pass

    def move(self, item: Item, *others: str, flag: bool = False, **extra: int):
        pass

    def same(self, other: Self):
        pass

    def anything(self, value: object):
        pass

    def unknown(self, value: Any):
        pass

    def generic(self, value: T) -> T:
        return value

    def defaulted(self, count: Item = Item()):
        pass

    @staticmethod
    def static(item: Item):
        pass

    def untyped(self, value):
        pass


class Middle(Base):
    def write(self, vals):
        return vals


class Leaf(Middle):
    def write(self, values):
        found = values.keys
        return values

    def move(self, item, *rest, flag=None, **options):
        moved = item
        spread = rest
        flagged = flag
        chosen = options
        return moved, spread, flagged, chosen

    def same(self, other):
        twin = other
        return twin

    def anything(self, value=1):
        kept = value
        return kept

    def unknown(self, value=""):
        text = value
        return text

    def generic(self, value):
        plain = value
        return plain

    def defaulted(self, count=None):
        counted = count
        return counted

    @staticmethod
    def static(item):
        fixed = item
        return fixed

    def untyped(self, value):
        bare = value
        return bare


class Reordered(Base):
    def move(self, flag, item, added=None):
        by_name_flag = flag
        by_name_item = item
        new_one = added
        return by_name_flag, by_name_item, new_one


class Choosing:
    @overload
    def pick(self, key: int) -> int: ...
    @overload
    def pick(self, key: str) -> str: ...


class Picking(Choosing):
    def pick(self, key):
        picked = key
        return picked


class Named:
    def __init__(self, message: str, level: int = 0):
        pass


class Wrapping(Named):
    def __init__(self, record, level=None):
        wrapped = record
        kept_level = level


class Copying(Base):
    def write(self, vals):  # copied in the body
        vals = dict(vals)
        return vals


class Sorting:
    def order(self, items: list[Item]):
        return sorted(items, key=lambda it: id(it))


def helper(vals, count=1):
    return vals

