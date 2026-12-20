Alias = str
Kind = str


class MethodScope:
    Alias = int
    Kind = bool
    field: Alias

    def method(self, value: Alias) -> Alias:
        return value

    def eager_generic[Q](self, value: Kind) -> Kind:
        return value

    def nested(self):
        def inner(value: Alias) -> Alias:
            return value

        return inner

    def nested_generic(self):
        def inner[Q](value: Kind) -> Kind:
            return value

        return inner


class DeferredClass:
    class Below:
        pass

    reference: Below


method_result = MethodScope().method(1)
generic_result = MethodScope().eager_generic(1)
