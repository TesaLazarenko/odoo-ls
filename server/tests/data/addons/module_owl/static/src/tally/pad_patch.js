/** @odoo-module **/
import { patch } from "@web/core/utils/patch";
import { Pad } from "./pad";

patch(Pad.prototype, {
    onKey(ev) {
        this.label.length;
        return ev.key;
    },
});

patch(Pad.prototype, {});
