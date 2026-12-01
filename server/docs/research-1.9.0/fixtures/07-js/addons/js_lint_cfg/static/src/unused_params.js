/** @odoo-module **/
// Odoo's _eslintrc.json: "no-unused-vars": ["error", {"args": "none", "caughtErrors": "all"}]
export function onChange(record, changes) {
    return record.id;
}
export class Renderer {
    render(props, env) {
        return 1;
    }
}
export function unusedVariable() {
    const notRead = 1;
    try {
        return 2;
    } catch (error) {
        return 3;
    }
}
