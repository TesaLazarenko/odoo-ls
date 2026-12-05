class MyError(Exception):
    def explain(self, why): ...


ERRORS = (MyError, ValueError)
