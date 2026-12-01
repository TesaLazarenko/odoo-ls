/** @odoo-module **/
import { Component } from "@odoo/owl";

export class W08Thing extends Component {
    static template = "w08_lsp.Thing";
    setup() {
        this.count = 1;
    }
}
