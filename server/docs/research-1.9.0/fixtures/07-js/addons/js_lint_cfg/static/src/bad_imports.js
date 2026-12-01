/** @odoo-module **/
import { notThere } from "@web/core/does_not_exist";
import { registry, notExported } from "@web/core/registry";
import { a } from "./not_in_odoo_config";

export function useAll() {
    return [notThere, registry, notExported, a];
}
