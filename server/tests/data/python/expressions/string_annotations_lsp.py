import typing
import typing_extensions
import typing_extensions as te
from typing import Annotated, Literal
from typing import Annotated as A, Literal as L
from typing import cast
from typing import cast as alias_cast
from typing_extensions import cast as ext_alias

# примітка: é перед анотаціями
te_alias = cast
mod_alias = te


class Holder:
    plain: "Item"
    inner: list["Item"]
    union: "Item | None"
    nested: "list[Item]"
    nested_quoted: "list['Item']"
    escaped_quotes: "list[\"Item\"]"
    escaped_name: "list[\u0049tem]"
    named_escape: "list[\N{LATIN CAPITAL LETTER I}tem]"
    concat: "It" "em"
    concat_list: "list[" "Item]"
    concat_multiline: (
        "list["
        "Item]"
    )
    concat_split_multiline: (
        "It"
        "em"
    )
    attribute: "Outer.Inner"
    unicode: "list[Élément]"
    metadata: Annotated["Item", "Item"]
    literal: Literal["Item"]
    literal_string: "Literal['Item']"
    annotated_string: "Annotated['Item', 'Item']"
    literal_alias: L["Item"]
    annotated_alias: A["Item", "Item"]
    var_alias: "AliasToItem"
    bad_syntax: "list["
    empty_string: ""
    generic_holder: "list[Item]"


class Item:
    def ping(self) -> int: ...


AliasToItem = Item


class Outer:
    class Inner:
        pass


class Élément:
    pass


def generic[T](x: "list[T]") -> "T":
    return x


type Alias[T] = "list[T]"


def probe(x):
    a = typing.cast("Item", x)
    b = typing_extensions.cast("Item", x)
    c = te.cast("Item", x)
    d = mod_alias.cast("Item", x)
    e = cast("Item", x)
    f = alias_cast("Item", x)
    g = ext_alias("Item", x)
    h = te_alias("Item", x)
    i = cast(typ="Item", val=x)
    return a, b, c, d, e, f, g, h, i


def custom_cast_scope(x):
    def cast(a, b):
        return b
    fake = cast("Item", x)
    return fake


def cast_parameter(cast, x):
    parameter_cast = cast("Item", x)
    return parameter_cast


def cast_assigned(x):
    cast = lambda typ, value: value
    assigned_cast = cast("Item", x)
    return assigned_cast


def cast_prospective(x):
    prospective_cast = cast("Item", x)
    cast = lambda typ, value: value
    return prospective_cast
