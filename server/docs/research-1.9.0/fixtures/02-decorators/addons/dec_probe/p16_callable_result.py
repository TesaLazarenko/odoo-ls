# 16. Result of a callable type or of __call__ naming an imported class
import decimal
from decimal import Decimal
from typing import Callable


class Local:
    def one(self, x): ...


def c_imported() -> Callable[[int], Decimal]: ...
def c_module() -> Callable[[int], decimal.Decimal]: ...
def c_local() -> Callable[[int], Local]: ...


c_imported()(1).quantize()       # L16 probe: OLS01007 if Decimal is known
c_module()(1).quantize()         # L17 probe
c_local()(1).one()               # L18 probe


class CallsImported:
    def __call__(self, x) -> Decimal: ...


class CallsLocal:
    def __call__(self, x) -> Local: ...


CallsImported()(1).quantize()    # L29 probe
CallsLocal()(1).one()            # L30 probe


def to_decimal(f) -> Callable[..., Decimal]: ...


@to_decimal
def d1(a): ...


d1(1).quantize()                 # L40 probe
