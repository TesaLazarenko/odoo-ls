/** @odoo-module **/
// Odoo: "no-restricted-syntax": ["error", "PrivateIdentifier"]; "no-dupe-args"
export class Counter {
    #count = 0;
    increment() {
        this.#count++;
        return this.#count;
    }
}
