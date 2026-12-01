/** @odoo-module **/
import { Component } from "@odoo/owl";

/** An Owl 2 component whose file the client does not open: its template still sees its props. */
export class TallyBadge extends Component {
    static template = "module_owl.TallyBadge";
    static props = { count: Number };
}
