import functools
from collections import OrderedDict


class bound_partial:
    def __init__(self, f):
        self.f = f

    def __get__(self, obj, cls=None):
        return functools.partial(self.f, obj)


class value_desc:
    def __init__(self, f):
        self.f = f

    def __get__(self, obj, cls=None) -> OrderedDict:
        return self.f(obj)


class HandlerMethod:
    def __init__(self, name, func):
        self.name = name
        self.func = func
        functools.update_wrapper(self, func)

    def __get__(self, instance, owner=None):
        if instance is None:
            return self.func
        return self.func.__get__(instance, owner)


class A:
    @bound_partial
    def m(self, x) -> OrderedDict:
        return OrderedDict()

    @value_desc
    def v(self) -> OrderedDict:
        return OrderedDict()

    def use(self):
        self.m(1)
        self.m(1).move_to_end()  # OLS01007
        self.v.move_to_end()  # OLS01007
        self.v.popitem()
        self.v()  # OLS01015


class Controller:
    @HandlerMethod('init', lambda self, store, flag=False: OrderedDict())
    def store_init(self, store, flag=False) -> OrderedDict:
        return OrderedDict()


class SubController(Controller):
    def store_init(self, store, flag=False):
        super().store_init(store, flag=flag)
        self.store_init(store)
        Controller().store_init(store).move_to_end()  # OLS01007
        self.store_init()  # OLS01007


class Properties:
    def __init__(self):
        self._v = OrderedDict()

    def _get_w(self) -> OrderedDict:
        return self._v

    def _set_w(self, value):
        self._v = value

    w = property(_get_w, _set_w)

    def _get_x(self) -> OrderedDict:
        return self._v

    x = property(_get_x)

    @x.setter
    def x(self, value):
        self._v = value

    y = property(lambda self: OrderedDict(), fset=lambda self, value: None)

    def use(self):
        self.w.move_to_end()  # OLS01007
        self.w = OrderedDict()
        self.only_get = None
        self.x.move_to_end()  # OLS01007
        self.x = OrderedDict()
        self.y.move_to_end()  # OLS01007
        self.y = OrderedDict()


Properties().w.move_to_end()  # OLS01007
