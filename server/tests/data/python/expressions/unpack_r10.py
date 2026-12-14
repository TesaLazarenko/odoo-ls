# T3: a starred target
for t3_x, *t3_y in [(1, 2, 3)]:
    pass

t3_a, *t3_b = 1, 2, 3
*t3_c, t3_d = 1, 2, 3
t3_e, *t3_f, t3_g = 1, "s", 3, 4.0


# T4: chained targets, a nested literal target list
t4_a, t4_b = t4_x = 1, "s"
t4_c, t4_d = [t4_e, t4_f] = 1, "s"


# T5: a nested target of a non-literal value
def nested() -> tuple[int, tuple[str, float]]:
    ...


def nested_list() -> tuple[int, list[str]]:
    ...


t5_a, (t5_b, t5_c) = nested()
t5_d, [t5_e, t5_f] = nested_list()
t5_g, (t5_h, t5_i) = 1, ("s", 2.5)


# T6: attributes as targets
def flat() -> tuple[int, str]:
    ...


class Holder:
    def __init__(self):
        self.t6_a, self.t6_b = flat()
        self.t6_f, self.t6_g = 1, "s"
        t6_n, self.t6_m = flat()
        self.t6_p, t6_q = flat()
        self.t6_r, self.t6_s = 1, "s"
        self.t6_t, t6_u = 1, "s"
        t6_v, self.t6_w = 1, "s"


holder = Holder()
shown_t6_a = holder.t6_a
shown_t6_b = holder.t6_b
shown_t6_f = holder.t6_f
shown_t6_g = holder.t6_g
shown_t6_m = holder.t6_m
shown_t6_p = holder.t6_p
shown_t6_t = holder.t6_t
shown_t6_w = holder.t6_w


# N1: the value tuple is evaluated before any target is assigned
class Swapper:
    def __init__(self):
        self.n1_x = 1

    def swap(self):
        # `self.n1_y` is first declared here: it takes the OLD `self.n1_x` (int)
        self.n1_x, self.n1_y = self.n1_y, self.n1_x

    def read(self):
        n1_shown_x = self.n1_x
        n1_shown_y = self.n1_y


def n1_swap_names():
    n1_a = 1
    n1_b = "s"
    n1_a, n1_b = n1_b, n1_a
    n1_shown_a = n1_a
    n1_shown_b = n1_b


# N2: starred and attribute targets inside nested targets
def pair2() -> tuple[int, tuple[str, str, float]]:
    ...


def nested_attr() -> tuple[int, tuple[str, float]]:
    ...


n2_a, (*n2_b, n2_c) = pair2()


class Nested:
    def __init__(self):
        self.n2_c, (self.n2_d, self.n2_e) = nested_attr()


n2_holder = Nested()
n2_shown_c = n2_holder.n2_c
n2_shown_d = n2_holder.n2_d
n2_shown_e = n2_holder.n2_e


# S1: a star at the top level of a non-literal known tuple
def four() -> tuple[int, str, bytes, float]:
    ...


s1_a, *s1_b, s1_c = four()
*s1_d, s1_e = four()
for s1_f, *s1_g, s1_h in [four()]:
    pass


# R2-I1: a star before targets, the value is a list or a variadic tuple
def strs_list() -> list[str]:
    ...


def ints_list() -> list[int]:
    ...


def var_tuple() -> tuple[int, ...]:
    ...


r1_s = "a.b.c"
r1_head, *r1_mid, r1_tail = r1_s.split(".")
*r1_skip, r1_a, r1_b = ints_list()
r1_p, r1_q, *r1_m, r1_c = var_tuple()
r1_x, *r1_y, r1_z = strs_list()


# R2-N1: a nested target after a star must be read from the right position
def five() -> tuple[int, str, bytes, tuple[int, float], str]:
    ...


n1b_x, *n1b_r, (n1b_a, n1b_b), n1b_y = five()


# R2-I2(c): both attributes are first declared by a swap; there is no value to know
class Cycle:
    def swap(self):
        self.c_x, self.c_y = self.c_y, self.c_x

    def read(self):
        c_shown_x = self.c_x
        c_shown_y = self.c_y
