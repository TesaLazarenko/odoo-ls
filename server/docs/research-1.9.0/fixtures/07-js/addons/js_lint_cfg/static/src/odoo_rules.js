/** @odoo-module **/
import { a } from "./not_in_odoo_config";
import { b } from "./not_in_odoo_config";
// rules of Odoo's configuration that the server does not run
export function curlyMissing(x) {
    if (x) return a;
    let neverReassigned = b;
    return neverReassigned;
}
export function undefinedGlobal() {
    return someUndeclaredGlobal + 1;
}
export function restrictedGlobal() {
    return event.target;
}
export function caseDeclaration(k) {
    switch (k) {
        case 1:
            const value = 2;
            return value;
    }
    return 0;
}
export function prototypeBuiltin(o) {
    return o.hasOwnProperty("x");
}
export function emptyBlock(x) {
    if (x) {
    }
}
