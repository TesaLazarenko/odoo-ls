# 03. Descriptors with __get__ used as decorators
import functools
from collections import OrderedDict


class bound_partial:
    """A method decorator that is a descriptor: A().m is what __get__ gives."""
    def __init__(self, f):
        self.f = f

    def __get__(self, obj, cls=None):
        return functools.partial(self.f, obj)


class value_desc:
    """A descriptor giving a value: like a property."""
    def __init__(self, f):
        self.f = f

    def __get__(self, obj, cls=None) -> OrderedDict:
        return self.f(obj)


class A:
    @bound_partial
    def m(self, x) -> OrderedDict:
        return OrderedDict()

    @value_desc
    def v(self) -> OrderedDict:
        return OrderedDict()

    def use(self):
        self.m(1)                    # L34 correct: silent
        self.m(1).move_to_end()      # L35 probe (partial -> OrderedDict)
        self.v.move_to_end()         # L36 probe: __get__ gives OrderedDict
        self.v.popitem()             # L37 correct: silent
        self.v()                     # L38 real error (OrderedDict not callable): not expected to be reported


# The shape of Odoo 20 mail/tools/store_handler.py: a descriptor made with update_wrapper(self, func).
class HandlerMethod:
    def __init__(self, name, func):
        self.name = name
        self.func = func
        functools.update_wrapper(self, func)

    def __get__(self, instance, owner=None):
        if instance is None:
            return self.func
        return self.func.__get__(instance, owner)


def handler(name):
    def handler__decorator(func):
        return HandlerMethod(name, func)
    return handler__decorator


class Controller:
    @handler('init')
    def store_init(self, store, flag=False) -> OrderedDict:
        return OrderedDict()


class SubController(Controller):
    def store_init(self, store, flag=False):
        super().store_init(store, flag=flag)     # L68 correct: silent
        self.store_init(store)                   # L69 correct: silent
        Controller().store_init(store).move_to_end()  # L70 probe
        self.store_init()                        # L71 real error: reported (the override in SubController is not decorated)
