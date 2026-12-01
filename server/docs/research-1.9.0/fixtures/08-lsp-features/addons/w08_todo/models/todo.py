from collections import OrderedDict
from odoo import fields, models


def od():
    return OrderedDict()


def star(flag):
    # python_utils.rs:132 unpack with a starred target
    x1, *x2, x3 = 1, 2, od()
    x3.move_to_end()          # L13 expect OLS01007 (x3 is OrderedDict)
    y1, *y2, y3 = od(), 1, 2
    y1.move_to_end()          # L15 expect OLS01007
    z1, *z2 = od(), od()
    z2.append(1, 2)           # L17 z2 is a list: expect OLS01007


def subscript(flag):
    # evaluation.rs:1663 subscript of a value with several evaluations
    if flag:
        v = ['x']
    else:
        v = [od()]
    v[0].move_to_end()        # L26 v[0] may be OrderedDict


def calls(flag):
    # evaluation.rs:1049 call of a name bound to several functions
    def t1():
        return od()

    def t2():
        return 5
    fn = t1 if flag else t2
    fn().move_to_end()        # L37 may be OrderedDict


def defaults(n=od(), s='x'):
    # python_arch_builder.rs:735 default value not evaluated
    n.move_to_end()           # L42 n is an OrderedDict by default
    return s


def loop_else():
    # python_arch_eval.rs:1267 for/else
    for _i in range(3):
        w = od()
    else:
        w = 'x'
    return w.move_to_end()    # L52 w is 'x' at runtime (no break): str has no move_to_end


def cyclic(node):
    # python_arch_eval.rs:539 cyclic evaluation
    node = node
    while node:
        node = node.parent
    return node


class W08Todo(models.Model):
    _name = 'w08.todo'
    _description = 'Todo'
    _rec_name = 'nope'        # L66 Odoo: AssertionError Invalid _rec_name at registry load

    qty = fields.Integer()
    flag = fields.Boolean()

    def use_mixin(self):
        return self.env['w08.todo'].helper_m()   # L72 helper_m(self, a): expect OLS01007


class W08TodoNoName(models.Model):
    _name = 'w08.todo.noname'
    _description = 'No name'
    qty = fields.Integer()


class W08TodoUse(models.Model):
    _name = 'w08.todo.use'
    _description = 'Use'

    def union_attr(self, flag):
        # evaluation.rs:1663: a subscript keeps the first evaluation only
        recs = self.env['w08.todo.noname'] if flag else self.env['w08.todo']
        a = recs.flag            # L87 union: flag exists on w08.todo only
        b = recs[0].flag         # L88 subscript of the union
        return a, b


def cyc(d: OrderedDict = None):
    # python_arch_eval.rs:539: `d = d or {}` evaluates d to itself
    d = d or {}
    d.move_to_end()          # L95 d: OrderedDict | dict
    return d


def cyc2(d: OrderedDict = None):
    # python_arch_eval.rs:539 with a conditional expression (as `cr = self.cr if cr is None else cr` in odoo/api.py)
    d = od() if d is None else d
    d.move_to_end()          # L103 d: OrderedDict either way
    e = d
    e.move_to_end()          # L105
    return d


class Foo:
    def m(self, x):
        return x


class Bar:
    def m(self):
        return 1


def cyc3(d: Foo = None):
    # python_arch_eval.rs:539: the Foo of the parameter is dropped
    d = Bar() if d is None else d
    return d.m(1)            # L122 valid at runtime when d is a Foo


def cyc4(d: Foo = None):
    if d is None:
        d = Bar()
    return d.m(1)            # L128 same without the self reference
