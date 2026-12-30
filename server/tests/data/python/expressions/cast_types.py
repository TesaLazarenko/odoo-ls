from typing import Any, cast
from typing import cast as alias_cast
import typing
import typing as t
import typing_extensions
import typing_extensions as te
from typing_extensions import cast as ext_reexport


class Item:
    def need(self, a): ...


class Box:
    def get(self, a):
        return Item()


def probes(x):
    cast_item = cast(Item, x)
    cast_str = cast("Item", x)
    cast_typing = typing.cast(Item, x)
    cast_ext = typing_extensions.cast("Item", x)
    cast_union = cast("Item | None", x)
    cast_list = cast("list[Item]", x)
    cast_box = cast("Box", x)
    cast_unknown = cast(Unknown, x)  # OLS01018
    cast_item
    cast_str
    cast_typing
    cast_ext
    cast_union
    cast_list
    cast_box
    cast_unknown


assigned = typing.cast
te_alias = cast
alias_chain = te_alias
t_alias = t.cast
ext_alias = te.cast
ext_import_alias = alias_cast
annot_alias: Any = cast


def probes_valid_keywords(x):
    cast_kw = cast(typ=Item, val=x)
    cast_mixed = cast(Item, val=x)
    cast_typing_kw = typing.cast(typ="Item", val=x)
    cast_alias = alias_cast(Item, x)
    cast_t = t.cast(Item, x)
    cast_te = te.cast(Item, x)
    cast_assigned = assigned(Item, x)
    cast_te_alias = te_alias("Item", x)
    cast_alias_chain = alias_chain(Item, x)
    cast_t_alias = t_alias(Item, x)
    cast_ext_alias = ext_alias(Item, x)
    cast_ext_import_alias = ext_import_alias(Item, x)
    cast_ext_reexport = ext_reexport(Item, x)
    local_alias = cast
    cast_local_alias = local_alias(Item, x)
    cast_annot_alias = annot_alias(Item, x)
    cast_kw
    cast_mixed
    cast_typing_kw
    cast_alias
    cast_t
    cast_te
    cast_assigned
    cast_te_alias
    cast_alias_chain
    cast_t_alias
    cast_ext_alias
    cast_ext_import_alias
    cast_ext_reexport
    cast_local_alias
    cast_annot_alias


def probes_dynamic(*args, **kwargs):
    cast_star = cast(*args)
    cast_star_kwargs = cast(**kwargs)
    cast_tuple_star = cast(*(Item, None))
    cast_star_typ = cast(*args, typ=Item)
    cast_star
    cast_star_kwargs
    cast_tuple_star
    cast_star_typ


def bad_shapes(x):
    cast()  # OLS01007
    cast(Item)  # OLS01007
    cast(Item, x, x)  # OLS01007
    cast(unknown_kw=x)  # OLS01007, OLS01008
    cast(Item, x, typ=Item)  # OLS01008
    cast(typ=Item)  # OLS01007
    alias_cast()  # OLS01007
    assigned(Item, x, x)  # OLS01007
    cast(Item, val=x)
    cast(typ=Item, val=x)
    cast(Item, x).need(1)
    cast(Item, x).need()  # OLS01007
    cast("Item", x).need()  # OLS01007


def late_alias_probe(x):
    late_alias_value = late_alias(Item, x)
    late_alias_value
    return late_alias_value


def late_import_probe(x):
    late_import_value = late_cast(Item, x)
    late_import_value
    return late_import_value


late_alias = cast
from typing import cast as late_cast
