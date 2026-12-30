def outer():
    Alias = int

    def f(x: Alias) -> Alias:
        return x

    return f

result = outer()(1)

Alias = str

def outer_forward():
    def f(x: ForwardAlias) -> ForwardAlias:
        return x

    class ForwardAlias:
        pass

    return f

forward_result = outer_forward()(None)
