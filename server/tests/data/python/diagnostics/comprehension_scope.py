class Other:
    def ping(self, a, b): ...


class Item:
    def ping(self, a): ...


def items() -> list[Item]: ...


def shadow(rows):
    x = Other()
    [x.ping(1) for x in items()]
    {x.ping(1) for x in items()}
    {x: x.ping(1) for x in items()}
    list(x.ping(1) for x in items())
    [x.ping(1) for x in rows]
    [[x.ping(1) for x in items()] for y in rows]
    [x.ping(1) for y in rows] # OLS01007
    x.ping(1, 2)
    x.ping(1) # OLS01007
    return [z for z in rows if (w := z)], w


x = Other()
[x.ping(1) for x in items()]
x.ping(1) # OLS01007


class Holder:
    item = None


def targets(data: dict, holder: Holder):
    x = Other()
    data['a'] = [x.ping(1) for x in items()]
    data[max(x.ping(1) for x in items())] = 1
    holder.item, data['b'] = 1, [x.ping(1) for x in items()]
    [x.ping(1) for x in items()][0].item = 1
    data[[x.ping(1) for x in items()][0]]: int = 1
    for data[[x.ping(1) for x in items()][0]] in range(3):
        x.ping(1) # OLS01007
    with open('a') as data[[x.ping(1) for x in items()][0]]:
        pass
    assert data, [x.ping(1) for x in items()]
    x.ping(1, 2)


# a `:=` is seen by what follows it in the same statement, not by what stands before it
y = Other()
first = [y.ping(1, 2), (y := Item()), y.ping(1), (y := Other()), y.ping(1, 2)]
y = Other()
print(y.ping(1, 2), y := Item(), y.ping(1), *[y.ping(1)], **{'a': y.ping(1)})
y = Other()
pair = y.ping(1, 2), (y := Item()), y.ping(1)
y = Other()
mapping = {(y := Item()): y.ping(1), 'b': y.ping(1)}
y = Other()
text = f"{(y := Item())} {y.ping(1)}"
y = Other()
total = (y := Item()) == y.ping(1)
y = Other()
ternary = y.ping(1) if (y := Item()) else y.ping(1)
y = Other()
negated = y.ping(1) if not (y := Item()) else y.ping(1)
y = Other()
chained = y.ping(1) if items() and (y := Item()) else None
y = Other()
nested = [[y := Item(), y.ping(1)] for _ in range(3)]
y = Item()
own = [y := y.ping(1)]
y = Other()
wrong = [y := Item(), y.ping(1, 2)] # OLS01007


def walrus(data: dict):
    z = Other()
    data['a'] = [z := Item(), z.ping(1)]
    z = Other()
    assert (z := Item()), z.ping(1)
    z = Other()
    return [z := Item(), z.ping(1)]


class Parent:
    def method(self, a): ...

    @classmethod
    def build(cls, a): ...


class Child(Parent):
    # in a comprehension, `super()` is that of the method around it (Python 3.12)
    @classmethod
    def build(cls, a):
        [super().build(i) for i in range(a)]
        [super().method(cls, i) for i in range(a)]
        [super().method(i) for i in range(a)] # OLS01007
        return super().build(a)

    def method(self, a):
        [super().method(i) for i in range(a)]
        [super().method(self, i) for i in range(a)] # OLS01007
        return super().method(a)


# the target of the assignment is bound after its value, also when the value binds the same name
def same_name():
    v = Item() if (v := Other()) else Item()
    v.ping(1)
    v.ping(1, 2) # OLS01007


def nested_tests(flag):
    n = Other()
    print(1 if (n.ping(1) if (n := Item()) else 0) else 2)
    n = Other()
    print(1 if (n.ping(1, 2) if (n := Item()) else 0) else 2) # OLS01007


# the value is evaluated before the subscript of the target
def target_first(data):
    t = Other()
    data[(t := Item())] = t.ping(1, 2)
    t.ping(1)


# the message of an assert is evaluated when it fails
def message(flag):
    m = Other()
    assert flag, (m := Item())
    m.ping(1, 2)


# a handler and a `finally` are reached from each statement before
def handled(flag):
    h = Other()
    try:
        if flag:
            h = Item()
            raise KeyError()
    except KeyError:
        h.ping(1) # OLS01009
        h.ping(1, 2) # OLS01009
    return h


def finished(flag):
    f = Other()
    try:
        if flag:
            f = Item()
            return 1
    finally:
        f.ping(1) # OLS01009


def decorate(*args):
    return lambda function: function


# a `:=` of a decorator, of a default value and of the bases of a class
@decorate(decorated := Item())
def defaults(value=(default := Item())):
    return value


decorated.ping(1, 2) # OLS01007
default.ping(1, 2) # OLS01007
