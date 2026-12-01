# Names defined under `if TYPE_CHECKING:` (no `from __future__ import annotations`).
# Probe: `.need()` without its argument is OLS01007 when the type is known; `.upper(1)` is
# OLS01007 when the server wrongly takes a forward reference for the type `str`.
import typing
from typing import TYPE_CHECKING, Optional, TypeVar, cast

if TYPE_CHECKING:
    from .helpers import Item
    from collections import OrderedDict as OD
    ItemAlias = Item
    ItemList = list[Item]
    T = TypeVar("T", bound=Item)

    class Proto:
        def need(self, a): ...

if typing.TYPE_CHECKING:
    from .helpers import Item as Item2

if TYPE_CHECKING:
    from .helpers import Item as Item3
else:
    Item3 = dict


def p_import(x: Item) -> Item:  # 26
    return x


def p_import_quoted(x: "Item") -> "Item":  # 30
    return x


def p_typing_dot(x: Item2) -> Item2:  # 34
    return x


def p_alias(x: ItemAlias) -> ItemAlias:  # 38
    return x


def p_alias_list(x: ItemList) -> ItemList:  # 42
    return x


def p_typevar(x: T) -> T:  # 46
    return x


def p_class(x: Proto) -> Proto:  # 50
    return x


def p_else(x: Item3) -> Item3:  # 54
    return x


def p_od(x: OD) -> OD:  # 58
    return x


def p_od_quoted(x: "OD") -> "OD":  # 62
    return x


def probes(i, j: "Item", k: Optional["Item"], m: list["Item"], n: "Item | None", o: "list[Item]"):  # 66
    p_import(i).need()  # 67: unquoted import
    p_import_quoted(i).need()  # 68: quoted import
    p_import_quoted(i).upper(1)  # 69: if taken for str
    p_typing_dot(i).need()  # 70: typing.TYPE_CHECKING
    p_alias(i).need()  # 71: alias assigned under TYPE_CHECKING
    p_alias_list(i)[0].need()  # 72: list alias under TYPE_CHECKING
    p_typevar(i).need()  # 73: TypeVar bound under TYPE_CHECKING (unknown argument: bound)
    p_class(i).need()  # 74: class under TYPE_CHECKING
    p_else(i).need()  # 75: TYPE_CHECKING / else (Item3 = dict)
    p_od(i).move_to_end()  # 76: OrderedDict
    p_od_quoted(i).move_to_end()  # 77: OrderedDict quoted
    j.need()  # 78: parameter "Item"
    j.upper(1)  # 79: parameter "Item" taken for str?
    k.need()  # 80: Optional["Item"]
    m[0].need()  # 81: list["Item"]
    n.need()  # 82: "Item | None"
    o[0].need()  # 83: "list[Item]"
    cast("Item", i).need()  # 84: cast with a string
    cast(Item, i).need()  # 85: cast with the name (NameError at run time)


v_mod: "Item" = None  # 88
v_mod.need()  # 89: module variable annotated "Item"


class Holder:
    attr: "Item"  # 93
    attr2: Optional["Item"] = None  # 94

    def use(self):
        self.attr.need()  # 97
        self.attr2.need()  # 98
        local: "Item" = self.attr  # 99
        local.need()  # 100
