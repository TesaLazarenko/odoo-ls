/** @odoo-module **/
import { Component } from "@odoo/owl";
import { TallyCard } from "./tally_card";

/** Components written for Owl 2 (Odoo 17-19): their props are an array of names. */
export class ListedCard extends Component {
    static template = "module_owl.ListedCard";
    static props = ["label", "hint?", "readonly?", "data-x", "*"];

    get caption() {
        return this.props.label + this.props.hint + this.props.other.deep();
    }
}

/** A prop of the same name in another class of the file. */
export class SecondCard extends Component {
    static props = ["label"];

    get second() {
        return this.props.label;
    }
}

/** The style of Odoo 17. */
export class LateCard extends Component {
    get late() {
        return this.props.tardy;
    }
}
LateCard.props = ["tardy"];

/** No `static props`: those of its base. */
export class PlainCard extends ListedCard {
    get plain() {
        return this.props.hint;
    }
}

/** Its array replaces the props of its base, as in Owl. */
export class OwnCard extends TallyCard {
    static props = ["own"];

    get owned() {
        return this.props.own + this.props.title;
    }
}

/** Takes no prop. */
export class EmptyCard extends ListedCard {
    static props = [];

    get empty() {
        return this.props.label;
    }
}

/** Not only strings: its props are those of its base, as without the array. */
export class SpreadCard extends SecondCard {
    static props = [...SecondCard.props, "added"];

    get spread() {
        return this.props.added + this.props.label;
    }
}
