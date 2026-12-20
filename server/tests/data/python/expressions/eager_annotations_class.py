Kind = str


class Eager:
    Kind = int

    def run[Q](self, value: Kind) -> Kind:
        return value

    def outer(self):
        def nested[Q](value: Kind) -> Kind:
            return value

        return nested
