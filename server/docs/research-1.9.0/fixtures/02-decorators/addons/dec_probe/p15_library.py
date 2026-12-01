# 15. Decorators of a library without stubs (fixtures/02-decorators/lib/deco_lib on PYTHONPATH)
from collections import OrderedDict

from deco_lib import identity, inject_session, lib_count, lib_ident, lib_query


lib_query(1, 2)                  # L7 correct in Python (session injected): must be silent
lib_query(1, 2).move_to_end()    # L8 probe
lib_count([1])                   # L9 correct in Python (count(items)): must be silent
lib_count([1]).bit_length(1)     # L10 probe (int)
lib_ident(1).move_to_end()       # L11 probe


@inject_session
def mine(session, a) -> OrderedDict:
    return OrderedDict()


@identity
def mine2(a) -> OrderedDict:
    return OrderedDict()


mine(1)                          # L24 correct in Python: must be silent
mine2(1).move_to_end()           # L25 probe
mine2()                          # L26 real error
