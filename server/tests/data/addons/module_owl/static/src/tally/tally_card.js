/** @odoo-module **/
import { Component } from "@odoo/owl";

/** Components written for Owl 2 (Odoo 17-19): `static props` describes their props. */
export class TallyCard extends Component {
    static template = "module_owl.TallyCard";
    static props = {
        title: String,
        total: { type: Number, optional: true },
        onPick: Function,
    };

    get heading() {
        return this.props.title.toUpperCase();
    }

    pick() {
        this.props.onPick(this.props.total);
    }
}

/** Takes any prop besides its own (`"*": true`). */
export class LooseTally extends Component {
    static props = { "*": true, size: Number };

    get area() {
        return this.props.size * this.props.width;
    }
}

/** Its props are an array of names: they are known, their types are not. */
export class ListedTally extends Component {
    static props = ["label"];

    get caption() {
        return this.props.label;
    }
}

const sharedProps = { label: String };

/** Its props are a variable, not an object literal: left as they are. */
export class SharedTally extends Component {
    static props = sharedProps;

    get legend() {
        return this.props.label;
    }
}
