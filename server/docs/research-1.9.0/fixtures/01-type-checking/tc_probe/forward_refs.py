# Forward references to a class defined later in the file (no TYPE_CHECKING).
from typing import Optional, Union
from odoo import models


def fwd(x: "Later") -> "Later":  # 6
    return x


def fwd_union_op(x) -> "Later" | None:  # 10: TypeError at run time without the future import
    return x


def fwd_optional(x) -> Optional["Later"]:  # 14
    return x


def fwd_union(x) -> Union["Later", None]:  # 18
    return x


def fwd_text_union(x) -> "Later | None":  # 22
    return x


def fwd_list(x) -> list["Later"]:  # 26
    return x


def fwd_attr(x) -> "models.Model":  # 30
    return x


def fwd_bad(x) -> "Lator":  # 34: a typo, NameError for get_type_hints
    return x


class Later:
    def need(self, a):
        return a

    def me(self) -> "Later":  # 42
        return self


def probes(i):
    fwd(i).need()  # 47
    fwd_union_op(i).need()  # 48
    fwd_optional(i).need()  # 49
    fwd_union(i).need()  # 50
    fwd_text_union(i).need()  # 51
    fwd_list(i)[0].need()  # 52
    fwd_attr(i).browse(1, 2, 3, 4)  # 53: models.Model.browse
    fwd_bad(i).need()  # 54
    Later().me().need()  # 55
