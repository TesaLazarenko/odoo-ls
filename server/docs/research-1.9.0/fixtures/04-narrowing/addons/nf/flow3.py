import typing


# odoo/tests/common.py (20.0), HttpCase mock: the exact shapes
class Mock:
    def __init__(
        self,
        return_status: int | typing.Callable[[str], int] = 200,
        return_json: dict | typing.Callable[[str], dict] | None = None,
        return_body: bytes | str | typing.Callable[[str], bytes | str] | None = None,
    ):
        self.return_status = return_status if callable(return_status) else lambda _req: return_status
        self.return_json = None
        if callable(return_json):
            self.return_json = return_json
        elif return_json is not None:
            self.return_json = lambda _req: return_json
        self.return_body = return_body if callable(return_body) else lambda _req: return_body

    def use(self, req):
        a = self.return_status(req)  # L21
        b = self.return_json(req)  # L22
        c = self.return_body(req)  # L23
        return a, b, c


def q01(return_json: dict | typing.Callable[[str], dict] | None = None):
    return return_json("r")  # L28 dict instance is not callable; Callable fits


def q02(return_json: dict | None = None):
    return return_json("r")  # L32


def q03(f: typing.Callable[[str], dict]):
    g = f if callable(f) else (lambda _r: {})
    return g("r")  # L37


# populate shape, variants
class Gen1:
    def __init__(self, expr):
        def checked(**kw):
            return kw
        self.evaluation = checked

    def nxt(self, kwargs):
        return self.evaluation(**kwargs)  # L48


class Gen2:
    def __init__(self, expr):
        self.evaluation = eval(expr)

    def nxt(self, kwargs):
        return self.evaluation(**kwargs)  # L56


def q04(kwargs):
    def checked(**kw):
        return kw
    v = checked
    return v(**kwargs)  # L63


def q05(kwargs):
    def checked(**kw):
        return kw
    v = checked if kwargs else eval("1")
    return v(**kwargs)  # L70


# an attribute declared `Any = None`, set to a cursor elsewhere, guarded by `is None`
from typing import Any  # noqa: E402

from odoo import sql_db  # noqa: E402


class Runner:
    def __init__(self):
        self.listen_cr: Any = None

    def start(self):
        self.listen_cr = sql_db.db_connect("postgres").cursor()

    def stop(self):
        if self.listen_cr is None:
            return
        self.listen_cr.close()  # L89
