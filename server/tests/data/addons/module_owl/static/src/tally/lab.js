/** @odoo-module **/
import { Component } from "@odoo/owl";
import { Counter } from "../counter/counter";

/** Its template is named with backticks, no substitution. */
export class TickBox extends Component {
    static template = `module_owl.TickBox`;

    ticks = 3;

    onKey(ev) {
        return ev;
    }
}

/** Odoo 17 style: template and props are assigned after the class. */
export class Dial extends Component {
    get dialLabel() {
        return "dial";
    }

    reading() {
        return this.props.level + this.props.label.length;
    }
}
Dial.template = "module_owl.Dial";
Dial.props = {
    level: Number,
    label: { type: String, optional: true },
};

const suffix = "Dyn";

/** The backtick string has a substitution: no template is named. */
export class Dyn extends Component {
    static template = `module_owl.${suffix}`;

    dynMember = 1;
}

/** An assignment to an object that is no class. */
export const holder = { heldMember: 1 };
holder.template = "module_owl.Held";

/** An assignment to a class this file imports, not one it declares. */
Counter.template = "module_owl.Counter2";

/** The template walks an object and a Map, and handles events inline. */
export class Gauge extends Component {
    static template = "module_owl.Gauge";

    /** @type {Record<string, number>} */
    totals = {};
    /** @type {Map<number, string>} */
    names = new Map();

    onKey(key) {
        return key;
    }
}

/** Review of package A: empty values in loops, loops over odd collections, words after `any`. */
export class Sieve extends Component {
    static template = "module_owl.Sieve";

    rows = [{ name: "a" }];
    grown = {};
    /** @type {Record<number, Date>} */
    dated = {};
    /** @type {unknown} */
    mystery = {};
    /** @type {string} */
    word = "ab";
    /** @type {any} */
    anything = {};
    beats = 3;

    setup() {
        this.late = {};
    }
}
