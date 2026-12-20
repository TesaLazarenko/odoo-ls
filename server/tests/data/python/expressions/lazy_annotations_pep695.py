class BoundOwner[T: Later]:
    Later = int


type Alias = Later


class C[T: Later]:
    pass


class Later:
    def need(self, a): ...
