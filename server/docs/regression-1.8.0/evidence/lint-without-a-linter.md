# The lint diagnostics no ESLint, TypeScript or unicorn version reports in the same way: what the source shows.

## no-unused-vars, the two j of mocha.js (ESLint and TypeScript count `j += 3` in a for update as a use)
### mocha.js, the function around line 5364: every line naming j
`function toByteArray$1(b64) {` (lines 5359-5400)
```
5364: var i, j, l, tmp, placeHolders, arr;
5383: for (i = 0, j = 0; i < l; i += 4, j += 3) {
```

### mocha.js, the function around line 8092: every line naming j
`function toByteArray(b64) {` (lines 8087-8128)
```
8092: var i, j, l, tmp, placeHolders, arr;
8111: for (i = 0, j = 0; i < l; i += 4, j += 3) {
```

Only `var j`, `j = 0` and `j += 3`: no expression reads j for anything else; the value cannot change what the function does.
Run in Node with and without j, on 2000 random inputs, toByteArray gives the same bytes, those of the input (e2e/node_unused_j.js,
e2e/result-node-unused-j.txt); the function of line 5364 is the same code (`$1` names aside).

## unicorn/no-useless-spread that unicorn 80 no longer reports, [...x.map(f)]: x is an array
Checked by running or by the library itself: Odoo 18 gives the field `views` of its 72 window actions as a list, an array
once in JSON (`e2e/odoo_action_views.sh`, `e2e/result-odoo18-action-views.txt`); the jQuery Odoo ships
(web/static/lib/jquery/jquery.js:174) defines `toArray` as `return slice.call( this );`, `slice = arr.slice`: an Array.
- website/static/src/snippets/s_table_of_content/options.js:183-184: const headingsEls = this.$target.find(this.targetedElements).toArray();  (line 108, jQuery toArray())
- web/static/src/webclient/actions/action_service.js:408: action.views, the field views of ir.actions.act_window: act.views = [(view.view_id.id, view.view_mode) for view in act.view_ids] (odoo/addons/base/models/ir_actions.py:282, a list, JSON array in the client)
- web/static/tests/legacy/helpers/utils.js:232 and mail/static/tests/mail_test_helpers_contains.js:58: args.touches, given by the tests as arrays: 16:        touches: [ 26:        touches: [ 81:        touches: [touch], (web/static/tests/legacy/mobile/helpers.js)

## unicorn/no-useless-spread no unicorn version reports
- html_editor/static/src/main/media/media_plugin.js:58: [...(c ? [] : [x])]: both branches are new arrays, the spread copies one again
- mail/static/src/core/common/failure_model.js:38: new Set([...a.map(f).filter(g)]): Set takes any iterable
Node runs both forms and their form without the spread: the same array, the same set (e2e/result-node-spreads.txt).
