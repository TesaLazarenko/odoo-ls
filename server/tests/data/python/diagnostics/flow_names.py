class Item:
    def ping(self, a): ...


class Other:
    def ping(self, a, b): ...


class Failure(Exception):
    def hint(self, a): ...


class Fatal(Exception):
    def hint(self, a): ...


def get() -> Item: ...


def walrus_on_the_left():
    if (m := get()) is not None:
        m.ping() # OLS01007
    v = (y := get()) is None
    y.ping(1, 2) # OLS01007
    if 1 == (z := get()):
        z.ping() # OLS01007
    return v


def except_names(e: Other):
    try:
        pass
    except Failure as e:
        e.hint() # OLS01007
        e.hint(1)
    except (Failure, Fatal) as err:
        err.hint() # OLS01007
        err.hint(1)
    except Exception as exc:
        exc.with_traceback() # OLS01007
    e.ping(1, 2)


def unknown_class(errors):
    try:
        pass
    except errors as e:
        e.hint()


class Registry:
    def __getitem__(self, model_name: str) -> Item: ...
    def __delitem__(self, model_name: str): ...


def deleted_item(registry: Registry):
    try:
        pass
    finally:
        del registry['added.model']
