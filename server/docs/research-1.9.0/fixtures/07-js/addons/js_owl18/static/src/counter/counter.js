/** @odoo-module **/
import { Component, useState } from "@odoo/owl";
import { registry } from "@web/core/registry";
import { useService } from "@web/core/utils/hooks";
import { patch } from "@web/core/utils/patch";
import { FormController } from "@web/views/form/form_controller";

export class Counter extends Component {
    static template = "js_owl18.Counter";
    static props = { label: String, start: { type: Number, optional: true } };

    setup() {
        this.orm = useService("orm");
        this.state = useState({ count: this.props.start || 0 });
    }

    async increment() {
        this.state.count++;
        const records = await this.orm.searchRead("res.partner", [], ["name"]);
        return records;
    }
}

registry.category("actions").add("js_owl18.counter", Counter);

patch(FormController.prototype, {
    setup() {
        super.setup(...arguments);
        this.counterOrm = useService("orm");
    },
});
