// Set methods of ES2025 that Node 20 lacks, for eslint-plugin-unicorn 80 (it only builds sets with them)
const define = (name, fn) => { if (!Set.prototype[name]) Object.defineProperty(Set.prototype, name, { value: fn, writable: true, configurable: true }); };
define('union', function (other) { return new Set([...this, ...other.keys()]); });
define('intersection', function (other) { return new Set([...this].filter((x) => other.has(x))); });
define('difference', function (other) { return new Set([...this].filter((x) => !other.has(x))); });
define('symmetricDifference', function (other) { const o = new Set(other.keys()); return new Set([...[...this].filter((x) => !o.has(x)), ...[...o].filter((x) => !this.has(x))]); });
define('isSubsetOf', function (other) { return [...this].every((x) => other.has(x)); });
define('isSupersetOf', function (other) { return [...other.keys()].every((x) => this.has(x)); });
define('isDisjointFrom', function (other) { return [...this].every((x) => !other.has(x)); });
// iterator helpers of ES2025 (`iterator.some(...)`), on the prototype of every iterator
const IteratorPrototype = Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]()));
const defineIt = (name, fn) => { if (!IteratorPrototype[name]) Object.defineProperty(IteratorPrototype, name, { value: fn, writable: true, configurable: true }); };
defineIt('toArray', function () { return [...this]; });
defineIt('some', function (fn) { let i = 0; for (const x of this) if (fn(x, i++)) return true; return false; });
defineIt('every', function (fn) { let i = 0; for (const x of this) if (!fn(x, i++)) return false; return true; });
defineIt('find', function (fn) { let i = 0; for (const x of this) if (fn(x, i++)) return x; return undefined; });
defineIt('forEach', function (fn) { let i = 0; for (const x of this) fn(x, i++); });
defineIt('reduce', function (fn, ...init) { let acc = init.length ? init[0] : undefined, first = !init.length, i = 0; for (const x of this) { if (first) { acc = x; first = false; } else acc = fn(acc, x, i); i++; } return acc; });
defineIt('map', function* (fn) { let i = 0; for (const x of this) yield fn(x, i++); });
defineIt('filter', function* (fn) { let i = 0; for (const x of this) if (fn(x, i++)) yield x; });
defineIt('flatMap', function* (fn) { let i = 0; for (const x of this) yield* fn(x, i++); });
defineIt('take', function* (n) { let i = 0; if (n <= 0) return; for (const x of this) { yield x; if (++i >= n) return; } });
defineIt('drop', function* (n) { let i = 0; for (const x of this) { if (i++ >= n) yield x; } });
