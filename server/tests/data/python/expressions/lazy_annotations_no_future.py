from datetime import date


def f_later(x) -> Later:
    ...


class Holder:
    def when(self) -> date:
        return date.today()


class Later:
    def need(self, a): ...


later_result = f_later(None)
later_result.need()  # OLS01007
when_value = Holder().when()
when_value
