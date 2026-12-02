"""`isinstance(self.x, T)` narrows the attribute while nothing may have changed it: a call with two arguments is wrong
only for `A`, so it is reported where the attribute is surely one."""
import contextlib


class A:
    def one(self, a): ...
    def norm(self): ...


class B:
    def one(self, a, b): ...
    def norm(self): ...


class Mixin:
    def one(self, a, b, c): ...


class AMixin(A, Mixin):
    def one(self, *args): ...


class Sub(A):
    def one(self, a, b, c=1): ...


def get_b() -> B: ...


class Node:
    def __init__(self, x: A | B, parent: "Node", a: A, maybe: A | None):
        self.x = x
        self.parent = parent
        self.a = a
        self.maybe = maybe
        self.unknown = undefined_thing()  # noqa

    @property
    def prop(self) -> A | B: ...

    def change(self):
        self.x = B()

    # --- narrowed
    def narrowed(self):
        if isinstance(self.x, A):
            self.x.one(1, 2) # OLS01007
            self.x.one(1)
            self.x.norm()
            self.x.one(1, 2) # OLS01007
            y = self.x.one(1, 2) # OLS01007
            self.z = self.x.one(1, 2) # OLS01007
        if not isinstance(self.x, B):
            self.x.one(1, 2) # OLS01007
        if not isinstance(self.x, A):
            return
        self.x.one(1, 2) # OLS01007

    def narrowed_assert(self):
        assert isinstance(self.x, A)
        self.x.one(1, 2) # OLS01007

    def narrowed_and(self, flag):
        if flag and isinstance(self.x, A) and self.x.one(1, 2): # OLS01007
            self.x.one(1, 2) # OLS01007
        return isinstance(self.x, A) and self.x.one(1, 2) # OLS01007

    def narrowed_ternary(self):
        return self.x.one(1, 2) if isinstance(self.x, A) else self.x.one(1, 2) # OLS01007

    def narrowed_after_call(self):
        if get_b() and isinstance(self.x, A):
            self.x.one(1, 2) # OLS01007

    def narrowed_loop(self, items):
        for i in items:
            if isinstance(self.x, A):
                self.x.one(1, 2) # OLS01007
        while isinstance(self.x, A):
            self.x.one(1, 2) # OLS01007

    def narrowed_deep(self):
        if isinstance(self.parent.x, A):
            self.parent.x.one(1, 2) # OLS01007

    def narrowed_comprehension(self, items):
        if isinstance(self.x, A):
            [self.x.one(1, 2) for i in items] # OLS01007

    def narrowed_optional(self):
        if isinstance(self.maybe, A):
            self.maybe.one(1, 2) # OLS01007

    def narrowed_subclass(self):
        if isinstance(self.a, Sub):
            self.a.one(1, 2)
            self.a.one(1) # OLS01007

    def narrowed_root(self, node):
        if isinstance(node, Node) and isinstance(node.x, A):
            node.x.one(1, 2) # OLS01007

    # --- the root is another object
    def root_assigned(self, node: "Node", other: "Node"):
        if isinstance(node.x, A):
            node = other
            node.x.one(1, 2)

    def root_tuple(self, node: "Node", other: "Node"):
        assert isinstance(node.x, A)
        node, other = other, node
        node.x.one(1, 2)

    def root_branch(self, node: "Node", other: "Node", flag):
        assert isinstance(node.x, A)
        if flag:
            node = other
        node.x.one(1, 2)

    def root_walrus(self, node: "Node", other: "Node"):
        assert isinstance(node.x, A)
        if (node := other):
            node.x.one(1, 2)

    def root_for(self, node: "Node", nodes: list["Node"]):
        assert isinstance(node.x, A)
        for node in nodes:
            node.x.one(1, 2)

    def root_walk(self, node: "Node"):
        while isinstance(node.x, A):
            node = node.parent
            node.x.one(1, 2)

    def root_except(self, node: "Node"):
        assert isinstance(node.x, A)
        try:
            pass
        except Exception as node:
            node.x.one(1, 2)

    def root_match(self, node: "Node", nodes: list["Node"]):
        assert isinstance(node.x, A)
        match nodes:
            case [node]:
                node.x.one(1, 2)

    def root_comprehension(self, node: "Node", nodes: list["Node"]):
        assert isinstance(node.x, A)
        [node.x.one(1, 2) for node in nodes]

    def root_lambda(self, node: "Node"):
        assert isinstance(node.x, A)
        return lambda node: node.x.one(1, 2)

    def root_nested_parameter(self, node: "Node"):
        assert isinstance(node.x, A)

        def inner(node: "Node"):
            node.x.one(1, 2)
        return inner

    def nested(self):
        assert isinstance(self.x, A)

        def inner():
            self.x.one(1, 2)
        return inner, lambda: self.x.one(1, 2)

    # --- stores
    def store(self, node: "Node", bs: list[B], cm):
        assert isinstance(self.x, A)
        self.x = B()
        self.x.one(1, 2)

    def store_tuple(self):
        assert isinstance(self.x, A)
        self.x, z = B(), 1
        self.x.one(1, 2)

    def store_tuple_plain(self, b: B):
        assert isinstance(self.x, A)
        self.x, z = b, 1
        self.x.one(1, 2)

    def store_parent(self, other: "Node"):
        assert isinstance(self.parent.x, A)
        self.parent = other
        self.parent.x.one(1, 2)

    def store_alias(self, other: "Node", b: B):
        me = self
        assert isinstance(self.x, A)
        me.x = b
        self.x.one(1, 2)

    def store_for(self, bs: list[B]):
        assert isinstance(self.x, A)
        for self.x in bs:
            self.x.one(1, 2)
        self.x.one(1, 2)

    def store_with(self, cm):
        assert isinstance(self.x, A)
        with cm as self.x:
            self.x.one(1, 2)

    def store_augmented(self, b: B):
        assert isinstance(self.x, A)
        self.x += b
        self.x.one(1, 2)

    def store_del(self):
        assert isinstance(self.x, A)
        del self.x
        self.x.one(1, 2)

    def store_annotated(self, b: B):
        assert isinstance(self.x, A)
        self.x: B = b
        self.x.one(1, 2)

    def store_setattr(self, b: B):
        assert isinstance(self.x, A)
        setattr(self, 'x', b)
        self.x.one(1, 2)

    def store_subscript(self, b: B):
        assert isinstance(self.x, A)
        self['x'] = b
        self.x.one(1, 2)

    def store_loop(self, items, b: B):
        assert isinstance(self.x, A)
        for i in items:
            self.x.one(1, 2)
            self.x = b

    def store_loop_while(self, i, b: B):
        assert isinstance(self.x, A)
        while i:
            if i:
                self.x.one(1, 2)
            self.x = b

    # --- calls
    def call(self):
        assert isinstance(self.x, A)
        self.change()
        self.x.one(1, 2)

    def call_given(self, f):
        assert isinstance(self.x, A)
        f(self)
        self.x.one(1, 2)

    def call_own_given(self):
        assert isinstance(self.x, A)
        self.x.one(self)
        self.x.one(1, 2)

    def call_super(self):
        assert isinstance(self.x, A)
        super().change()
        self.x.one(1, 2)

    def call_alias(self):
        ch = self.change
        assert isinstance(self.x, A)
        ch()
        self.x.one(1, 2)

    def call_nested(self):
        def swap():
            self.x = B()
        if isinstance(self.x, A):
            swap()
            self.x.one(1, 2)

    def call_in_attribute(self, f):
        assert isinstance(self.x, A)
        f().y
        self.x.one(1, 2)

    def call_in_test(self, flag):
        if isinstance(self.x, A) and self.change():
            self.x.one(1, 2)
        if isinstance(self.x, A):
            if flag and self.change():
                pass
            else:
                self.x.one(1, 2)

    def call_in_elif(self, flag):
        assert isinstance(self.x, A)
        if flag and self.change():
            pass
        elif flag:
            self.x.one(1, 2)

    def call_in_if(self, flag):
        assert isinstance(self.x, A)
        if flag and self.change():
            pass
        self.x.one(1, 2)

    def call_in_statement(self):
        assert isinstance(self.x, A)
        return self.change(), self.x.one(1, 2)

    def call_in_ternary(self):
        assert isinstance(self.x, A)
        return self.x.one(1, 2) if self.change() else 0

    def call_in_operand(self):
        assert isinstance(self.x, A)
        return self.change() or self.x.one(1, 2)

    def call_in_comprehension(self, items):
        assert isinstance(self.x, A)
        [(self.x.one(1, 2), self.change()) for i in items]

    def call_in_comprehension_test(self, items):
        assert isinstance(self.x, A)
        [self.x.one(1, 2) for i in items if self.change()]

    def call_in_generator(self, items):
        assert isinstance(self.x, A)
        g = (self.x.one(1, 2) for i in items)
        self.change()
        return g

    def call_in_guard(self, v):
        assert isinstance(self.x, A)
        match v:
            case 1 if self.change():
                pass
            case 2:
                self.x.one(1, 2)

    def call_in_try(self):
        try:
            self.change()
            assert isinstance(self.x, A)
        except Exception:
            self.x.one(1, 2)
        finally:
            self.x.one(1, 2)

    def call_in_decorator(self, f):
        assert isinstance(self.x, A)

        @f
        def inner(): ...
        self.x.one(1, 2)

    def call_in_default(self):
        assert isinstance(self.x, A)

        def inner(a=self.change()): ...
        self.x.one(1, 2)

    def call_in_class(self):
        assert isinstance(self.x, A)

        class C:
            a = self.change()
        self.x.one(1, 2)

    def with_block(self):
        assert isinstance(self.x, A)
        with self:
            self.x.one(1, 2)

    def with_exit(self):
        with contextlib.suppress(Exception):
            assert isinstance(self.x, A)
        self.x.one(1, 2)

    def yields(self):
        assert isinstance(self.x, A)
        yield 1
        self.x.one(1, 2)

    def rebound_elsewhere(self):
        assert isinstance(box.x, A)
        rebind()
        box.x.one(1, 2)

    # --- types
    def unrelated(self):
        if isinstance(self.a, Mixin):
            self.a.one(1)

    def unresolved(self):
        if isinstance(self.x, (A, Unresolved)):  # noqa
            self.x.one(1, 2)

    def property_of(self):
        if isinstance(self.prop, A):
            self.prop.one(1, 2)

    def one_branch(self, flag):
        if flag:
            assert isinstance(self.x, A)
        self.x.one(1, 2)


class Other(Node):
    def own_property(self):
        if isinstance(self.x, AMixin):
            self.x.one(1, 2)


box = Node(A(), None, A(), None)
if not isinstance(box.x, A):
    raise ValueError
box.x.one(1, 2) # OLS01007


def rebind():
    global box
    box = Node(B(), None, A(), None)


def module_level():
    box.x.one(1, 2)


def parameter(box: Node):
    box.x.one(1, 2)
