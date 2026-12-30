import sys


def after_return():
    return 1
    "x".upper(1)  # OLS02005


def after_raise():
    raise ValueError()
    [1].append()  # OLS02005


def after_exit():
    sys.exit(0)
    b"".decode(1, 2, 3, 4)
