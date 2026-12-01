/** @odoo-module **/
import { notThere } from "@module_owl/does_not_exist";
import { Greeting, notExported } from "@module_owl/greeting/greeting";
import { local } from "./not_a_file";
import answer from "./../greeting/utils";
export { Greeting as Hello, alsoNotExported } from "@module_owl/greeting/greeting";
// Not checked: a name of another path (alias=), a package, an `@odoo/...` name, a file without header.
import { aliased_thing } from "@fixture/aliased";
import { useSpeaker } from "@module_dep/core/hooks";
import { Component } from "@odoo/owl";
import "@module_owl/../lib/bundle/bundle";
import { anything } from "luxon";

export function useAll() {
    return [notThere, Greeting, notExported, local, answer, aliased_thing, useSpeaker, Component, anything];
}
