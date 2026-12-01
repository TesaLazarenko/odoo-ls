/** @odoo-module **/
import { Component } from "@odoo/owl";

/** A component whose template is written for Owl 2 (Odoo 17-19): its members are named bare. */
export class Tally extends Component {
    static template = "module_owl.Tally";

    setup() {
        this.state = { count: 0 };
        this.records = [{ id: 1, name: "one" }];
    }

    increment(step) {
        this.state.count += step;
    }
}
