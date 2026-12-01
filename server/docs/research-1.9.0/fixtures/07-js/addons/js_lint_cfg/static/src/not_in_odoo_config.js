/** @odoo-module **/
// rules oxc runs by default that Odoo's configuration does not enable
export function shortCircuit(cb) {
    cb && cb();
}
export function sized(n) {
    return new Array(n);
}
export function spreadFallback(options) {
    return { ...(options || {}) };
}
