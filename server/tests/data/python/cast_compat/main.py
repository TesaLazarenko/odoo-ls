import typing
from typing import Self
from typing_extensions import Self as ExtSelf  # noqa: F401

from .compat import cast as compat_cast
from .compat import ext_cast as compat_ext_cast
from .compat import t as compat_typing
from .stars import cast as star_cast
from .stars import *


class Item:
    def need(self, a): ...


class Box:
    def clone(self) -> Self:
        return self

    def probes(self):
        cast_self = compat_cast(Self, self)
        cast_self_text = compat_cast("Self", self)
        cast_typing_self = typing.cast(Self, self)
        cast_ext_self = compat_ext_cast("Self", self)
        cast_self
        cast_self_text
        cast_typing_self
        cast_ext_self
        return cast_self, cast_self_text, cast_typing_self, cast_ext_self


def probes(x):
    cast_compat_import = compat_cast("Item", x)
    cast_compat_ext = compat_ext_cast("Item", x)
    cast_compat_module = compat_typing.cast("Item", x)
    cast_star = cast("Item", x)
    cast_star_explicit = star_cast("Item", x)
    cast_empty_tuple_star = cast(*(), "Item", x)
    cast_empty_list_star = cast(*[], "Item", x)
    cast_list_star = cast(*["Item", None])
    cast_star_typ_val = cast(*("Item",), val=x)
    cast_compat_import
    cast_compat_ext
    cast_compat_module
    cast_star
    cast_star_explicit
    cast_empty_tuple_star
    cast_empty_list_star
    cast_list_star
    cast_star_typ_val
    return (
        cast_compat_import,
        cast_compat_ext,
        cast_compat_module,
        cast_star,
        cast_star_explicit,
        cast_empty_tuple_star,
        cast_empty_list_star,
        cast_list_star,
        cast_star_typ_val,
    )
