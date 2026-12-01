# A base class chosen by TYPE_CHECKING, as `_CursorProtocol` in odoo/sql_db.py (19/20) and
# `_base_PsycoConnection` in odoo/tests/test_cursor.py (20).
import typing

from .helpers import Item

if typing.TYPE_CHECKING:
    _Protocol = Item
else:
    _Protocol = object


class Derived(_Protocol):  # 13: OLS01003 today (two definitions of the base)
    pass


def probe():
    Derived().need()  # 18: OLS01007 if the type checking base is taken
