/** @odoo-module **/

/** A plain class, the target of a `patch()`. */
export class Pad {
    /** @type {{ n: number } | undefined} */
    state;
    label = "pad";

    /** @param {{ key: string }} ev */
    onKey(ev) {
        return ev.key;
    }

    load() {}
}
