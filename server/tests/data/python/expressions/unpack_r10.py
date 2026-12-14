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
t5_d, [t5_e, t5_f] = nested()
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
