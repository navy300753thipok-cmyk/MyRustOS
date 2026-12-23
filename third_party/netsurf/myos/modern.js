/*
 * modern.js - what pages of today expect from a browser, on top of NetSurf's own bindings (which stop around 2010).
 * Part of the NetSurf port of My Rust OS, GPL version 2 like NetSurf itself.
 *
 * Runs once in every page before its first script. "N" are the functions of script_myos.c; they are taken off the
 * global object at once, so a page can never call them: they reach further than a page may.
 */
(() => {
"use strict";
const N = globalThis.__myos;
delete globalThis.__myos;
const window = globalThis, document = window.document;
const { setTimeout, setInterval } = window;
const clearTimeout = (f => id => { if (typeof id === "number") f.call(window, id); })(window.clearTimeout), clearInterval = clearTimeout;
const define = (target, methods) => {
	for (const key of Reflect.ownKeys(methods)) {
		const d = Object.getOwnPropertyDescriptor(methods, key);
		d.enumerable = false;
		d.configurable = true;
		Object.defineProperty(target, key, d);
	}
	return target;
};
/* the same, but never over something that is there */
const add = (target, methods) => {
	for (const key of Reflect.ownKeys(methods)) if (!(key in target)) define(target, { __proto__: null, [key]: undefined }), Object.defineProperty(target, key, { ...Object.getOwnPropertyDescriptor(methods, key), enumerable: false, configurable: true });
};
const report = e => { try { console.error(e); } catch (x) {} };
const guard = (f, self, ...args) => { try { return f.apply(self, args); } catch (e) { report(e); } };
const later = f => { Promise.resolve().then(f).catch(report); };
const isNode = v => typeof v === "object" && v !== null && typeof v.nodeType === "number";

/* the prototypes of NetSurf's objects: made visible as constructors */
const P = N.prototypes();
/* tags the bindings have no class for: made here, and worn by such elements from now on */
const tags = {};
for (const [name, ...list] of [["HTMLTemplateElement", "template"], ["HTMLDialogElement", "dialog"], ["HTMLDetailsElement", "details"], ["HTMLVideoElement", "video"], ["HTMLAudioElement", "audio"],
	["HTMLSpanElement", "span"], ["HTMLPictureElement", "picture"], ["HTMLSourceElement", "source"], ["HTMLOutputElement", "output"], ["HTMLProgressElement", "progress"], ["HTMLFieldSetElement", "fieldset"],
	["HTMLStyleElement", "style"], ["HTMLLinkElement", "link"], ["HTMLLabelElement", "label"], ["HTMLAreaElement", "area"], ["HTMLMetaElement", "meta"], ["HTMLTableRowElement", "tr"], ["HTMLUListElement", "ul"], ["HTMLDataElement", "data"], ["HTMLTimeElement", "time"],
	["HTMLSlotElement", "slot"],
	["SVGElement", "svg", "path", "g", "circle", "rect", "use", "line", "polygon"]])
	{ if (!P[name]) P[name] = Object.create(name === "SVGElement" ? P.Element : P.HTMLElement); if (!P.EventTarget.isPrototypeOf(P[name])) Object.setPrototypeOf(P[name], P.Element); for (const t of list) tags[t] = P[name]; }
for (const name of ["CharacterData", "DocumentFragment", "Text"]) { if (!P[name]) P[name] = Object.create(P.Node); if (!P.Node.isPrototypeOf(P[name])) Object.setPrototypeOf(P[name], P.Node); }
tags["#document-fragment"] = P.DocumentFragment;
const NodeP = P.Node, ElementP = P.Element, DocumentP = P.Document, HTMLElementP = P.HTMLElement, EventP = P.Event;
const native = { append: NodeP.appendChild, insert: NodeP.insertBefore, remove: NodeP.removeChild, replace: NodeP.replaceChild, clone: NodeP.cloneNode,
	setAttribute: ElementP.setAttribute, getAttribute: ElementP.getAttribute, hasAttribute: ElementP.hasAttribute, removeAttribute: ElementP.removeAttribute,
	createElement: DocumentP.createElement, createEvent: DocumentP.createEvent, listen: P.EventTarget.addEventListener, unlisten: P.EventTarget.removeEventListener, dispatch: P.EventTarget.dispatchEvent };
const attr = (e, n) => native.getAttribute.call(e, n);

/* ---------- events ---------- */

const made = new Set();
function makeEvent(cls, base, fields) {
	const C = function (type, init) {
		if (!new.target) throw new TypeError(cls + " needs new");
		if (arguments.length === 0) throw new TypeError("an event needs a type");
		const e = native.createEvent.call(document, "Event");
		init = init || {};
		e.initEvent(String(type), !!init.bubbles, !!init.cancelable);
		Object.setPrototypeOf(e, new.target.prototype);
		define(e, { __proto__: null, composed: !!init.composed, timeStamp: performance.now() });
		for (const f in fields) Object.defineProperty(e, f, { value: f in init ? init[f] : fields[f], writable: true, configurable: true, enumerable: true });
		return e;
	};
	Object.defineProperty(C, "name", { value: cls, configurable: true });
	C.prototype = P[cls] || Object.create(base.prototype);
	define(C.prototype, { __proto__: null, constructor: C });
	if (base) Object.setPrototypeOf(C, base);
	made.add(cls);
	Object.defineProperty(window, cls, { value: C, writable: true, configurable: true, enumerable: false });
	return C;
}
define(EventP, {
	composedPath() { const path = []; for (let n = this.target; n; n = n.parentNode) path.push(n); if (path.length) path.push(window); return path; },
	get srcElement() { return this.target; },
	get returnValue() { return !this.defaultPrevented; },
	set returnValue(v) { if (!v) this.preventDefault(); },
	get cancelBubble() { return false; },
	set cancelBubble(v) { if (v) this.stopPropagation(); }
});
add(EventP, { timeStamp: 0, composed: false });
const Event = makeEvent("Event", null, {});
Object.assign(Event, { NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 });
const UIEvent = makeEvent("UIEvent", Event, { view: null, detail: 0 });
const mouse = { view: null, detail: 0, clientX: 0, clientY: 0, screenX: 0, screenY: 0, pageX: 0, pageY: 0, offsetX: 0, offsetY: 0, movementX: 0, movementY: 0, button: 0, buttons: 0, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, relatedTarget: null };
const MouseEvent = makeEvent("MouseEvent", UIEvent, mouse);
makeEvent("PointerEvent", MouseEvent, { ...mouse, pointerId: 1, pointerType: "mouse", isPrimary: true, width: 1, height: 1, pressure: 0 });
makeEvent("WheelEvent", MouseEvent, { ...mouse, deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 });
makeEvent("DragEvent", MouseEvent, { ...mouse, dataTransfer: null });
makeEvent("KeyboardEvent", UIEvent, { view: null, detail: 0, key: "", code: "", keyCode: 0, which: 0, charCode: 0, location: 0, repeat: false, isComposing: false, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false });
makeEvent("FocusEvent", UIEvent, { relatedTarget: null });
makeEvent("InputEvent", UIEvent, { data: null, inputType: "", isComposing: false });
makeEvent("CustomEvent", Event, { detail: null });
define(window.CustomEvent.prototype, { initCustomEvent(type, bubbles, cancelable, detail) { this.initEvent(type, bubbles, cancelable); Object.defineProperty(this, "detail", { value: detail, configurable: true, writable: true }); } });
makeEvent("MessageEvent", Event, { data: null, origin: "", lastEventId: "", source: null, ports: [] });
makeEvent("ErrorEvent", Event, { message: "", filename: "", lineno: 0, colno: 0, error: null });
makeEvent("PromiseRejectionEvent", Event, { promise: null, reason: undefined });
makeEvent("ProgressEvent", Event, { lengthComputable: false, loaded: 0, total: 0 });
makeEvent("PopStateEvent", Event, { state: null });
makeEvent("HashChangeEvent", Event, { oldURL: "", newURL: "" });
makeEvent("PageTransitionEvent", Event, { persisted: false });
makeEvent("StorageEvent", Event, { key: null, oldValue: null, newValue: null, url: "", storageArea: null });
makeEvent("SubmitEvent", Event, { submitter: null });
makeEvent("AnimationEvent", Event, { animationName: "", elapsedTime: 0, pseudoElement: "" });
makeEvent("TransitionEvent", Event, { propertyName: "", elapsedTime: 0, pseudoElement: "" });
makeEvent("ClipboardEvent", Event, { clipboardData: null });
makeEvent("TouchEvent", UIEvent, { touches: [], targetTouches: [], changedTouches: [] });
/* keys: the bindings give "key", old pages ask for keyCode */
const codes = { Enter: 13, Escape: 27, Backspace: 8, Tab: 9, Delete: 46, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Home: 36, End: 35, PageUp: 33, PageDown: 34, " ": 32 };
define(window.KeyboardEvent.prototype, {
	get keyCode() { const k = this.key || ""; return codes[k] || (k.length === 1 ? k.toUpperCase().charCodeAt(0) : 0); },
	get which() { return this.keyCode; }
});

/* listeners of things that are not in the page: window, XMLHttpRequest, new EventTarget() ... */
const tables = new WeakMap();
function listen(target, type, callback, options) {
	if (typeof callback !== "function" && (typeof callback !== "object" || callback === null)) return;
	let table = tables.get(target);
	if (!table) tables.set(target, table = new Map());
	const o = typeof options === "object" && options !== null ? options : { capture: !!options };
	const list = table.get(type) || [];
	if (list.some(l => l.callback === callback && l.capture === !!o.capture)) return;
	if (o.signal) { if (o.signal.aborted) return; o.signal.addEventListener("abort", () => unlisten(target, type, callback, o)); }
	table.set(type, [...list, { callback, once: !!o.once, capture: !!o.capture }]);
}
function unlisten(target, type, callback, options) {
	const table = tables.get(target), capture = typeof options === "object" && options !== null ? !!options.capture : !!options;
	if (table && table.has(type)) table.set(type, table.get(type).filter(l => l.callback !== callback || l.capture !== capture));
}
function own(event, target) {
	for (const k of ["target", "currentTarget", "srcElement"]) Object.defineProperty(event, k, { value: target, configurable: true, writable: true });
}
function emit(target, event) {
	let stop = false, prevented = false;
	own(event, target);
	define(event, { __proto__: null, stopImmediatePropagation() { stop = true; }, preventDefault() { if (event.cancelable) prevented = true; }, get defaultPrevented() { return prevented; } });
	const on = target["on" + event.type];
	if (typeof on === "function") {
		const r = event.type === "error" && target === window ? guard(on, target, event.message, event.filename, event.lineno, event.colno, event.error) : guard(on, target, event);
		if (r === false) prevented = event.cancelable;
		if (event.type === "beforeunload") prevented = false;
	}
	const table = tables.get(target);
	for (const l of (table && table.get(event.type)) || []) {
		if (stop) break;
		if (l.once) unlisten(target, event.type, l.callback, l.capture);
		if (typeof l.callback === "function") guard(l.callback, target, event);
		else if (typeof l.callback.handleEvent === "function") guard(l.callback.handleEvent, l.callback, event);
	}
	N.drop(event);
	return !prevented;
}
const EventTarget = function EventTarget() {
	if (!new.target) throw new TypeError("EventTarget needs new");
};
EventTarget.prototype = P.EventTarget;
let moves = false, hovers = false;
const entered = new Set();
const throughDocument = new Set("click dblclick mousedown mouseup mousemove mouseover mouseout keydown keyup keypress input change submit focusin focusout wheel touchstart touchend touchmove pointerdown pointerup pointermove contextmenu".split(" "));
const wrapped = new WeakMap(), onetime = new WeakMap(); /* { handleEvent } -> function; node -> its { once: true } listeners */
define(P.EventTarget, {
	constructor: EventTarget,
	addEventListener(type, callback, options) {
		const self = this === undefined || this === null ? window : this;
		type = String(type);
		if (/move$/.test(type)) moves = true;
		if (/(enter|leave)$/.test(type)) hovers = true;
		if (isNode(self)) {
			if (typeof callback !== "function" && (typeof callback !== "object" || callback === null)) return;
			let f = callback;
			if (typeof callback === "object") { f = wrapped.get(callback); if (!f) wrapped.set(callback, f = e => typeof callback.handleEvent === "function" && callback.handleEvent(e)); }
			const capture = typeof options === "object" && options !== null ? !!options.capture : !!options;
			if (options && options.signal) { if (options.signal.aborted) return; options.signal.addEventListener("abort", () => self.removeEventListener(type, callback, capture)); }
			if (options && options.once) {
				let list = onetime.get(self);
				if (!list) onetime.set(self, list = []);
				if (list.some(l => l.f === f && l.type === type && l.capture === capture)) return;
				const l = { f, type, capture, run(e) { list.splice(list.indexOf(l), 1); native.unlisten.call(self, type, l.run, capture); return own_.call(self, e); } }, own_ = f;
				list.push(l);
				f = l.run;
			}
			native.listen.call(self, type, f, capture);
			return;
		}
		/* what bubbles up the page also reaches the window */
		if (self === window && throughDocument.has(type)) { document.addEventListener(type, callback, options); return; }
		listen(self, type, callback, options);
	},
	removeEventListener(type, callback, options) {
		const self = this === undefined || this === null ? window : this;
		type = String(type);
		if (isNode(self)) {
			const f = typeof callback === "object" && callback !== null ? wrapped.get(callback) : callback;
			const capture = typeof options === "object" && options !== null ? !!options.capture : !!options;
			if (typeof f !== "function") return;
			native.unlisten.call(self, type, f, capture);
			const list = onetime.get(self), i = list ? list.findIndex(l => l.f === f && l.type === type && l.capture === capture) : -1;
			if (i >= 0) { native.unlisten.call(self, type, list[i].run, capture); list.splice(i, 1); }
			return;
		}
		if (self === window && throughDocument.has(type)) { document.removeEventListener(type, callback, options); return; }
		unlisten(self, type, callback, options);
	},
	dispatchEvent(event) {
		const self = this === undefined || this === null ? window : this;
		if (!isNode(self)) return emit(self, event);
		N.hold(event);
		const r = native.dispatch.call(self, event);
		return r === undefined ? true : r;
	}
});
define(window, { __proto__: null, EventTarget });
const blobs = new Map();
const fire = (target, type, C = Event, init) => target.dispatchEvent(new C(type, init));

/* ---------- nodes ---------- */

const observers = new Set(), registry = new Map();
let queued = false;
function record(target, change) {
	if (observers.size === 0) return;
	for (const o of observers) o._see(target, change);
}
const kids = nodes => nodes.length === 1 && isNode(nodes[0]) ? nodes[0] : (() => {
	const f = document.createDocumentFragment();
	for (const n of nodes) native.append.call(f, isNode(n) ? n : document.createTextNode(String(n)));
	return f;
})();
const inside = n => { for (; n; n = n.parentNode) if (n === document) return true; return false; };
const parts = n => n.nodeType === 11 ? Array.from(n.childNodes) : [n];
/* scripts put into the page by a script run; <script> made by innerHTML do not */
function arrived(nodes) {
	for (const n of nodes) if (n.nodeType === 1 && (n.firstChild || /^(VIDEO|AUDIO|SOURCE)$/.test(n.nodeName))) wakeMedia(n);
	if (shadowCount > 0) { slotsLater(); for (const n of nodes) scopeStyles(n); }
	if (registry.size > 0) for (const n of nodes) if (inside(n)) upgradeTree(n);
}
function left(nodes) {
	if (registry.size > 0) for (const n of nodes) walk(n, e => { const d = upgraded.get(e); if (d && d.connected) { d.connected = false; if (e.disconnectedCallback) guard(e.disconnectedCallback, e); } });
}
function change(parent, before, node, act) {
	if (observers.size === 0 && registry.size === 0 && shadowCount === 0) return act();
	const list = parts(node), old = node.parentNode, previousSibling = before ? before.previousSibling : parent.lastChild;
	if (old && node.nodeType !== 11) { record(old, { type: "childList", removedNodes: [node], addedNodes: [], previousSibling: node.previousSibling, nextSibling: node.nextSibling }); left([node]); }
	const r = act();
	record(parent, { type: "childList", addedNodes: list, removedNodes: [], previousSibling, nextSibling: before || null });
	arrived(list);
	return r;
}
const need = (n, what) => { if (!isNode(n)) throw new TypeError(what + ": not a node"); return n; };
define(NodeP, {
	appendChild(node) { need(node, "appendChild"); change(this, null, node, () => native.append.call(this, node)); return node; },
	insertBefore(node, before) {
		need(node, "insertBefore");
		if (before === node) before = node.nextSibling;
		change(this, before || null, node, () => before ? native.insert.call(this, node, before) : native.append.call(this, node));
		return node;
	},
	removeChild(node) {
		need(node, "removeChild");
		if (node.parentNode !== this) throw new DOMException("the node is not a child of this node", "NotFoundError");
		const previousSibling = node.previousSibling, nextSibling = node.nextSibling;
		native.remove.call(this, node);
		record(this, { type: "childList", addedNodes: [], removedNodes: [node], previousSibling, nextSibling });
		left([node]);
		return node;
	},
	replaceChild(node, old) {
		need(node, "replaceChild"), need(old, "replaceChild");
		this.insertBefore(node, old);
		if (old.parentNode === this) this.removeChild(old);
		return old;
	},
	cloneNode(deep) { return native.clone.call(this, !!deep); },
	getRootNode() { let n = this; while (n.parentNode) n = n.parentNode; return n; },
	isSameNode(other) { return this === other; },
	get isConnected() { return inside(this); },
	get parentElement() { const p = this.parentNode; return p && p.nodeType === 1 ? p : null; },
	contains(other) { for (let n = other; n; n = n.parentNode) if (n === this) return true; return false; },
	hasChildNodes() { return this.firstChild !== null; }
});
{ /* textContent: the setter must tell observers */
	const d = Object.getOwnPropertyDescriptor(NodeP, "textContent");
	define(NodeP, {
		get textContent() { return this.nodeType === 9 ? null : d.get.call(this) ?? ""; },
		set textContent(v) {
			const old = observers.size > 0 || registry.size > 0 ? Array.from(this.childNodes) : [];
			d.set.call(this, v === null || v === undefined ? "" : String(v));
			if (old.length > 0 || observers.size > 0) { record(this, { type: "childList", addedNodes: Array.from(this.childNodes), removedNodes: old, previousSibling: null, nextSibling: null }); left(old); }
		}
	});
}
Object.assign(NodeP, { ELEMENT_NODE: 1, ATTRIBUTE_NODE: 2, TEXT_NODE: 3, CDATA_SECTION_NODE: 4, PROCESSING_INSTRUCTION_NODE: 7, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_TYPE_NODE: 10, DOCUMENT_FRAGMENT_NODE: 11,
	DOCUMENT_POSITION_DISCONNECTED: 1, DOCUMENT_POSITION_PRECEDING: 2, DOCUMENT_POSITION_FOLLOWING: 4, DOCUMENT_POSITION_CONTAINS: 8, DOCUMENT_POSITION_CONTAINED_BY: 16 });

const childNode = {
	remove() { const p = this.parentNode; if (p) p.removeChild(this); },
	before(...nodes) { const p = this.parentNode; if (p) p.insertBefore(kids(nodes), this); },
	after(...nodes) { const p = this.parentNode; if (p) p.insertBefore(kids(nodes), this.nextSibling); },
	replaceWith(...nodes) { const p = this.parentNode; if (p) p.replaceChild(kids(nodes), this); }
};
const elements = n => { const list = []; for (let c = n.firstChild; c; c = c.nextSibling) if (c.nodeType === 1) list.push(c); return list; };
/* an array that also answers like a NodeList */
const listOf = array => define(array, { __proto__: null, item: i => array[i] ?? null, namedItem: name => array.find(e => e.id === name || attr(e, "name") === name) || null });
const select = (root, selector, all) => {
	const r = N.select(root, String(selector), all);
	if (r === undefined) throw new DOMException("'" + selector + "' is not a selector this browser knows", "SyntaxError");
	return r;
};
const parentNode = {
	querySelector(s) { return select(this, s, false)[0] || null; },
	querySelectorAll(s) { return listOf(select(this, s, true)); },
	append(...nodes) { this.appendChild(kids(nodes)); },
	prepend(...nodes) { this.insertBefore(kids(nodes), this.firstChild); },
	replaceChildren(...nodes) { while (this.firstChild) this.removeChild(this.firstChild); if (nodes.length) this.append(...nodes); },
	get children() { return listOf(elements(this)); },
	get childElementCount() { return elements(this).length; },
	get firstElementChild() { return elements(this)[0] || null; },
	get lastElementChild() { return elements(this).at(-1) || null; }
};
const text = P.CharacterData || P.Text;
for (const p of [ElementP, text, P.DocumentType]) if (p) define(p, childNode);
for (const p of [ElementP, DocumentP, P.DocumentFragment]) if (p) define(p, parentNode);
/* fragments come from the bindings as plain nodes */
add(NodeP, { querySelector: parentNode.querySelector, querySelectorAll: parentNode.querySelectorAll, append: parentNode.append, prepend: parentNode.prepend, replaceChildren: parentNode.replaceChildren,
	getElementById(id) { return this.querySelector("#" + CSS.escape(id)); } });
Object.defineProperty(NodeP, "children", Object.assign(Object.getOwnPropertyDescriptor(parentNode, "children"), { enumerable: false }));
define(text, {
	get data() { return this.nodeValue; }, set data(v) { this.nodeValue = String(v); },
	get length() { return (this.nodeValue || "").length; },
	get wholeText() { return this.nodeValue; },
	appendData(s) { this.data += s; }, deleteData(o, n) { this.data = this.data.slice(0, o) + this.data.slice(o + n); },
	insertData(o, s) { this.data = this.data.slice(0, o) + s + this.data.slice(o); }, replaceData(o, n, s) { this.data = this.data.slice(0, o) + s + this.data.slice(o + n); },
	substringData(o, n) { return this.data.slice(o, o + n); },
	splitText(o) { const t = document.createTextNode(this.data.slice(o)); this.data = this.data.slice(0, o); if (this.parentNode) this.parentNode.insertBefore(t, this.nextSibling); return t; }
});

/* reading HTML back: the opposite of the parser */
const hollow = new Set("area base br col embed hr img input link meta param source track wbr".split(" ")), raw = new Set("script style xmp iframe noembed noframes noscript plaintext".split(" "));
const escapeText = s => s.replace(/[&<>\u00A0]/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", "\u00A0": "&nbsp;" })[c]);
const escapeValue = s => s.replace(/[&"\u00A0]/g, c => ({ "&": "&amp;", '"': "&quot;", "\u00A0": "&nbsp;" })[c]);
const tagOf = e => e.nodeName.toLowerCase();
function serialize(node) {
	const kind = node.nodeType;
	if (kind === 3) return node.parentNode && node.parentNode.nodeType === 1 && raw.has(tagOf(node.parentNode)) ? node.nodeValue : escapeText(node.nodeValue || "");
	if (kind === 8) return "<!--" + node.nodeValue + "-->";
	if (kind !== 1) return inner(node);
	const tag = tagOf(node);
	let s = "<" + tag;
	for (const [name, value] of N.attributes(node)) s += " " + name + '="' + escapeValue(value) + '"';
	return s + ">" + (hollow.has(tag) ? "" : inner(node) + "</" + tag + ">");
}
function inner(node) { let s = ""; for (let c = node.firstChild; c; c = c.nextSibling) s += serialize(c); return s; }
const setInner = Object.getOwnPropertyDescriptor(ElementP, "innerHTML").set;
const parse = html => { const box = native.createElement.call(document, "div"), f = document.createDocumentFragment(); setInner.call(box, String(html)); while (box.firstChild) native.append.call(f, box.firstChild); return f; };
/* rows and cells are thrown away by the parser when there is no table around them */
const around = { tr: ["<table><tbody>", 2], td: ["<table><tbody><tr>", 3], th: ["<table><tbody><tr>", 3], tbody: ["<table>", 1], thead: ["<table>", 1], tfoot: ["<table>", 1], col: ["<table><colgroup>", 2], option: ["<select>", 1] };
function parseFor(html) {
	html = String(html);
	const first = /^\s*(?:<!--[\s\S]*?-->\s*)*<([a-z]+)/i.exec(html), wrap = first && around[first[1].toLowerCase()];
	if (!wrap) return parse(html);
	let f = parse(wrap[0] + html);
	for (let i = 0; i < wrap[1]; i++) f = f.firstChild || f;
	const out = document.createDocumentFragment();
	while (f.firstChild) native.append.call(out, f.firstChild);
	return out;
}
const camel = s => s.replace(/-([a-z])/g, (m, c) => c.toUpperCase()), kebab = s => s.replace(/[A-Z]/g, c => "-" + c.toLowerCase());
const attrKey = {};
class Attr {
	#e; #value = "";
	constructor(key, name, e) { if (key !== attrKey) throw new TypeError("Illegal constructor"); this.name = this.nodeName = this.localName = name; this.#e = e; }
	get value() { return this.#e ? attr(this.#e, this.name) ?? "" : this.#value; } set value(v) { if (this.#e) this.#e.setAttribute(this.name, v); else this.#value = String(v); }
	get nodeValue() { return this.value; } get textContent() { return this.value; } get ownerElement() { return this.#e || null; }
	get nodeType() { return 2; } get specified() { return true; } get namespaceURI() { return null; } get prefix() { return null; }
}
made.add("Attr");
define(window, { __proto__: null, Attr });
const shadows = new WeakMap();
const boxOf = e => N.rect(e) || [0, 0, 0, 0, 0, 0, 0, 0];
class DOMRectReadOnly {
	constructor(x = 0, y = 0, width = 0, height = 0) { Object.assign(this, { x, y, width, height }); }
	get left() { return Math.min(this.x, this.x + this.width); } get right() { return Math.max(this.x, this.x + this.width); }
	get top() { return Math.min(this.y, this.y + this.height); } get bottom() { return Math.max(this.y, this.y + this.height); }
	toJSON() { const { x, y, width, height, left, right, top, bottom } = this; return { x, y, width, height, left, right, top, bottom }; }
}
class DOMRect extends DOMRectReadOnly {}
define(ElementP, {
	setAttribute(name, value) {
		name = String(name), value = String(value);
		const custom = upgraded.get(this);
		if (this.nodeName === "LINK" && /^(href|rel|media)$/.test(name) && inside(this)) later(() => N.link(this));
		if (observers.size === 0 && !custom && shadowCount === 0) return native.setAttribute.call(this, name, value);
		const oldValue = attr(this, name);
		native.setAttribute.call(this, name, value);
		if (name === "hidden" || name === "slot") slotsLater();
		record(this, { type: "attributes", attributeName: name, attributeNamespace: null, oldValue });
		if (custom && custom.watched.has(name) && this.attributeChangedCallback) guard(this.attributeChangedCallback, this, name, oldValue, value, null);
	},
	removeAttribute(name) {
		name = String(name);
		const custom = upgraded.get(this), oldValue = observers.size > 0 || custom ? attr(this, name) : null;
		native.removeAttribute.call(this, name);
		if (name === "hidden" || name === "slot") slotsLater();
		if (oldValue === null) return;
		record(this, { type: "attributes", attributeName: name, attributeNamespace: null, oldValue });
		if (custom && custom.watched.has(name) && this.attributeChangedCallback) guard(this.attributeChangedCallback, this, name, oldValue, null, null);
	},
	getAttribute(name) { return attr(this, String(name)); },
	toggleAttribute(name, force) { const on = force === undefined ? !this.hasAttribute(name) : !!force; if (on) { if (!this.hasAttribute(name)) this.setAttribute(name, ""); } else this.removeAttribute(name); return on; },
	getAttributeNames() { return N.attributes(this).map(a => a[0]); },
	hasAttributes() { return N.attributes(this).length > 0; },
	getAttributeNS(ns, name) { return this.getAttribute(name); }, setAttributeNS(ns, name, value) { this.setAttribute(name, value); }, hasAttributeNS(ns, name) { return this.hasAttribute(name); }, removeAttributeNS(ns, name) { this.removeAttribute(name); },
	getAttributeNode(name) { return attr(this, String(name)) === null ? null : new Attr(attrKey, String(name), this); },
	setAttributeNode(a) { this.setAttribute(a.name, a.value); return a; }, removeAttributeNode(a) { this.removeAttribute(a.name); return a; },
	get attributes() {
		const e = this, list = listOf(N.attributes(e).map(a => new Attr(attrKey, a[0], e)));
		define(list, { __proto__: null, getNamedItem: n => e.getAttributeNode(n), setNamedItem: a => e.setAttributeNode(a), removeNamedItem(n) { e.removeAttribute(n); } });
		for (const a of list) if (!(a.name in list)) Object.defineProperty(list, a.name, { value: a, configurable: true });
		return list;
	},
	matches(s) { const r = N.matches(this, String(s)); if (r === undefined) throw new DOMException("'" + s + "' is not a selector this browser knows", "SyntaxError"); return r; },
	closest(s) { for (let e = this; e && e.nodeType === 1; e = e.parentNode) if (e.matches(s)) return e; return null; },
	getElementsByClassName(names) { const s = String(names).trim().split(/\s+/).filter(Boolean).map(c => "." + CSS.escape(c)).join(""); return listOf(s ? select(this, s, true) : []); },
	get tagName() { return this.nodeName; },
	get localName() { return tagOf(this); },
	get namespaceURI() { return this.closest("svg") ? "http://www.w3.org/2000/svg" : "http://www.w3.org/1999/xhtml"; },
	get innerHTML() { return inner(this); },
	set innerHTML(html) {
		const old = observers.size > 0 || registry.size > 0 ? Array.from(this.childNodes) : [];
		html = html === null || html === undefined ? "" : String(html);
		if (/^\s*(?:<!--[\s\S]*?-->\s*)*<(tr|td|th|tbody|thead|tfoot|col|option)\b/i.test(html)) {
			while (this.firstChild) native.remove.call(this, this.firstChild);
			native.append.call(this, parseFor(html));
		} else setInner.call(this, html);
		if (observers.size > 0) record(this, { type: "childList", addedNodes: Array.from(this.childNodes), removedNodes: old, previousSibling: null, nextSibling: null });
		left(old);
		if (registry.size > 0 || shadowCount > 0) arrived(Array.from(this.childNodes));
	},
	get outerHTML() { return serialize(this); },
	set outerHTML(html) { this.replaceWith(parseFor(html)); },
	insertAdjacentHTML(where, html) { this.insertAdjacent(where, parseFor(html)); },
	insertAdjacentText(where, s) { this.insertAdjacent(where, document.createTextNode(s)); },
	insertAdjacentElement(where, e) { this.insertAdjacent(where, e); return e; },
	insertAdjacent(where, node) {
		where = String(where).toLowerCase();
		if (where === "beforebegin") this.before(node); else if (where === "afterbegin") this.insertBefore(node, this.firstChild);
		else if (where === "beforeend") this.appendChild(node); else if (where === "afterend") this.after(node);
		else throw new DOMException("no such place", "SyntaxError");
	},
	getBoundingClientRect() { const r = boxOf(this), [sx, sy] = N.scrolled(); return new DOMRect(r[0] - sx, r[1] - sy, r[2], r[3]); },
	getClientRects() { const r = this.getBoundingClientRect(); return listOf(r.width || r.height ? [r] : []); },
	get clientWidth() { return this === document.documentElement ? N.viewport()[0] : boxOf(this)[4]; },
	get clientHeight() { return this === document.documentElement ? N.viewport()[1] : boxOf(this)[5]; },
	get clientTop() { return 0; }, get clientLeft() { return 0; },
	get scrollWidth() { return Math.max(this.clientWidth, boxOf(this)[6]); }, get scrollHeight() { return Math.max(this.clientHeight, boxOf(this)[7]); },
	get scrollTop() { return this === document.documentElement || this === document.body ? N.scrolled()[1] : 0; },
	set scrollTop(v) { if (this === document.documentElement || this === document.body) N.scroll(N.scrolled()[0], +v || 0); },
	get scrollLeft() { return this === document.documentElement ? N.scrolled()[0] : 0; }, set scrollLeft(v) {},
	scrollIntoView() { const r = boxOf(this); N.scroll(0, r[1]); },
	scrollTo() {}, scroll() {}, scrollBy() {},
	attachShadow(init) {
		/* without real shadow trees: a child of its own that holds what the component draws */
		const root = document.createElement("div");
		native.setAttribute.call(root, "data-shadow", ++shadowCount);
		native.setAttribute.call(this, "data-shadow-host", shadowCount);
		define(root, { __proto__: null, host: this, mode: init && init.mode || "open", get activeElement() { return null; } });
		Object.defineProperty(root, "adoptedStyleSheets", { ...Object.getOwnPropertyDescriptor(adopting, "adoptedStyleSheets"), enumerable: false });
		shadows.set(this, root);
		hosts.add(this);
		slotsLater();
		native.append.call(this, root);
		return root;
	},
	get shadowRoot() { const r = shadows.get(this); return r && r.mode === "open" ? r : null; },
	get part() { return this.classList; }, get slot() { return attr(this, "slot") || ""; }, set slot(v) { this.setAttribute("slot", v); },
	animate() { const a = new EventTarget(); define(a, { __proto__: null, finished: Promise.resolve(a), playState: "finished", cancel() {}, finish() {}, play() {}, pause() {}, reverse() {}, onfinish: null }); setTimeout(() => emit(a, new Event("finish")), 0); return a; },
	getAnimations() { return []; }, setPointerCapture() {}, releasePointerCapture() {}, hasPointerCapture() { return false; }, requestFullscreen() { return Promise.reject(new TypeError("no full screen")); }
});
define(ElementP, { webkitMatchesSelector: ElementP.matches, msMatchesSelector: ElementP.matches });
const reflect = (p, names, kind) => { for (const n of names) { const a = { htmlFor: "for", className: "class", httpEquiv: "http-equiv", crossOrigin: "crossorigin", noModule: "nomodule", readOnly: "readonly", tabIndex: "tabindex", contentEditable: "contenteditable", noValidate: "novalidate", referrerPolicy: "referrerpolicy", fetchPriority: "fetchpriority", autocomplete: "autocomplete" }[n] || n.toLowerCase();
	Object.defineProperty(p, n, { configurable: true, enumerable: false,
		get: kind === "bool" ? function () { return this.hasAttribute(a); } : kind === "url" ? function () { const v = attr(this, a); return v === null ? "" : N.join(document.baseURI, v) || v; } : kind === "number" ? function () { return parseInt(attr(this, a), 10) || 0; } : function () { return attr(this, a) || ""; },
		set: kind === "bool" ? function (v) { this.toggleAttribute(a, !!v); } : function (v) { this.setAttribute(a, v); } }); } };
const data = new WeakMap();
define(HTMLElementP, {
	get dataset() {
		const e = this;
		let d = data.get(e);
		if (!d) data.set(e, d = new Proxy({}, {
			get: (t, k) => typeof k === "string" ? attr(e, "data-" + kebab(k)) ?? undefined : undefined,
			set: (t, k, v) => (e.setAttribute("data-" + kebab(k), v), true),
			has: (t, k) => typeof k === "string" && e.hasAttribute("data-" + kebab(k)),
			deleteProperty: (t, k) => (e.removeAttribute("data-" + kebab(k)), true),
			ownKeys: () => N.attributes(e).filter(a => a[0].startsWith("data-")).map(a => camel(a[0].slice(5))),
			getOwnPropertyDescriptor: (t, k) => { const v = typeof k === "string" ? attr(e, "data-" + kebab(k)) : null; return v === null ? undefined : { value: v, writable: true, enumerable: true, configurable: true }; }
		}));
		return d;
	},
	get innerText() { return this.textContent.replace(/[ \t\n]+/g, " ").trim(); }, set innerText(v) { this.textContent = v; },
	get outerText() { return this.innerText; },
	get offsetWidth() { return boxOf(this)[2]; }, get offsetHeight() { return boxOf(this)[3]; },
	get offsetTop() { const p = this.offsetParent; return boxOf(this)[1] - (p ? boxOf(p)[1] : 0); }, get offsetLeft() { const p = this.offsetParent; return boxOf(this)[0] - (p ? boxOf(p)[0] : 0); },
	get offsetParent() { if (!N.rect(this)) return null; for (let e = this.parentElement; e; e = e.parentElement) if (e === document.body || N.style(e, "position") !== "static") return e; return null; },
	get hidden() { return this.hasAttribute("hidden"); }, set hidden(v) { this.toggleAttribute("hidden", !!v); },
	get tabIndex() { const v = attr(this, "tabindex"); return v === null ? (/^(a|button|input|select|textarea)$/.test(tagOf(this)) ? 0 : -1) : parseInt(v, 10); }, set tabIndex(v) { this.setAttribute("tabindex", v); },
	get isContentEditable() { return false; },
	click() {
		if (this.disabled) return;
		const box = tagOf(this) === "input" && /^(checkbox|radio)$/.test(this.type) ? this : null, was = box && box.checked;
		if (box) box.checked = box.type === "radio" || !was;
		if (!this.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, composed: true }))) { if (box) box.checked = was; return; }
		if (box) { if (box.checked !== was) { fire(box, "input", Event, { bubbles: true }); fire(box, "change", Event, { bubbles: true }); } return; }
		const link = this.closest("a[href]"), button = this.closest("button,input[type=submit],input[type=image]");
		if (button && button.form && /^(submit|image)$/.test(button.type || "submit")) button.form.requestSubmit(button);
		else if (link) location.href = link.href;
	},
	focus() { if (document.activeElement !== this) { N.focus(this); active = this; } }, blur() { if (active === this) { N.focus(null); active = null; } },
	attachInternals() { return { setFormValue() {}, setValidity() {}, states: new Set(), shadowRoot: shadows.get(this) || null, form: null }; },
	showPopover() { this.removeAttribute("hidden"); }, hidePopover() {}, togglePopover() {}
});
/* the bindings have these for HTML elements only, <svg> needs them too */
const looks = new WeakMap();
for (const name in P) if (name !== "Element") delete P[name].style;
define(ElementP, { get style() { let s = looks.get(this); if (!s) looks.set(this, s = N.makeStyle(this)); return s; }, set style(v) { this.setAttribute("style", v); } });
for (const name of ["dataset", "focus", "blur", "tabIndex"]) { Object.defineProperty(ElementP, name, Object.getOwnPropertyDescriptor(HTMLElementP, name)); delete HTMLElementP[name]; }
let active = null;
reflect(HTMLElementP, ["nonce", "accessKey", "enterKeyHint", "inputMode", "contentEditable", "role", "ariaLabel"], "text");
reflect(HTMLElementP, ["draggable", "inert", "autofocus"], "bool");

/* ---------- special elements ---------- */

const link = new WeakMap();
const linkParts = {
	get href() { const v = attr(this, "href"); return v === null ? "" : N.join(document.baseURI, v) || v; }, set href(v) { this.setAttribute("href", v); },
	toString() { return this.href; }
};
for (const k of ["protocol", "host", "hostname", "port", "pathname", "search", "hash", "origin"])
	Object.defineProperty(linkParts, k, { get() { try { return new URL(this.href)[k]; } catch (e) { return ""; } }, set(v) { try { const u = new URL(this.href); u[k] = v; this.href = u.href; } catch (e) {} }, configurable: true });
define(P.HTMLAnchorElement, linkParts), define(P.HTMLAreaElement, linkParts);
reflect(P.HTMLAnchorElement, ["target", "rel", "download", "hreflang", "type", "ping", "referrerPolicy"], "text");
define(P.HTMLAnchorElement, { get relList() { return tokens(this, "rel"); }, get text() { return this.textContent; }, set text(v) { this.textContent = v; } });
reflect(P.HTMLImageElement, ["src", "currentSrc"], "url");
reflect(P.HTMLImageElement, ["alt", "srcset", "sizes", "loading", "decoding", "crossOrigin", "referrerPolicy", "fetchPriority"], "text");
const number = (p, names) => { for (const n of names) Object.defineProperty(p, n, { configurable: true, get() { return parseInt(attr(this, n), 10) || boxOf(this)[n === "width" ? 2 : 3]; }, set(v) { this.setAttribute(n, v); } }); };
number(P.HTMLImageElement, ["width", "height"]);
define(P.HTMLImageElement, {
	get complete() { return true; }, get currentSrc() { return this.src; },
	get naturalWidth() { return boxOf(this)[2] || parseInt(attr(this, "width"), 10) || 1; }, get naturalHeight() { return boxOf(this)[3] || parseInt(attr(this, "height"), 10) || 1; },
	decode() { return Promise.resolve(); }
});
{ /* new Image().src = ... : nobody shows it, but the page waits for "load" */
	const src = Object.getOwnPropertyDescriptor(P.HTMLImageElement, "src");
	define(P.HTMLImageElement, { get src() { return src.get.call(this); }, set src(v) { src.set.call(this, v); if (!inside(this)) setTimeout(() => { if (!inside(this)) fire(this, "load"); }, 20); } });
}
reflect(P.HTMLScriptElement, ["src"], "url"), reflect(P.HTMLScriptElement, ["type", "crossOrigin", "integrity", "charset", "referrerPolicy", "nonce"], "text"), reflect(P.HTMLScriptElement, ["async", "defer", "noModule"], "bool");
define(P.HTMLScriptElement, { get text() { return this.textContent; }, set text(v) { this.textContent = v; } });
reflect(P.HTMLLinkElement, ["href"], "url"), reflect(P.HTMLLinkElement, ["rel", "type", "media", "as", "crossOrigin", "integrity", "hreflang"], "text"), reflect(P.HTMLLinkElement, ["disabled"], "bool");
define(P.HTMLLinkElement, { get relList() { return tokens(this, "rel"); }, get sheet() { return sheetOf(this); } });
reflect(P.HTMLStyleElement, ["type", "media"], "text");
define(P.HTMLStyleElement, { get sheet() { return sheetOf(this); } });
reflect(P.HTMLIFrameElement, ["src"], "url"), reflect(P.HTMLIFrameElement, ["name", "allow", "loading", "srcdoc", "width", "height"], "text");
/* scripts cannot reach into other pages; an empty document keeps the old ones going that build a frame to look at it */
const insides = new WeakMap();
const insideOf = f => { if (!inside(f)) return null; let w = insides.get(f); if (!w) { const d = document.implementation.createHTMLDocument(""); define(d, { __proto__: null, open() { return d; }, write() {}, writeln() {}, close() {} }); insides.set(f, w = define(new EventTarget(), { __proto__: null, document: d, frameElement: f, parent: window, top: window, postMessage() {}, focus() {}, location: { href: "about:blank", replace() {} }, getComputedStyle: e => window.getComputedStyle(e) })); define(d, { __proto__: null, defaultView: w }); } return w; };
define(P.HTMLIFrameElement, { get contentWindow() { return insideOf(this); }, get contentDocument() { const w = attr(this, "src") ? null : insideOf(this); return w && w.document; } });
reflect(P.HTMLMetaElement, ["name", "content", "httpEquiv", "charset"], "text");
/* ---------- video and sound: the kernel plays (N.video), this is what a page sees of it ---------- */

const V = { url: 0, live: 1, close: 2, play: 3, seek: 4, volume: 5, status: 6, append: 8, remove: 9, buffered: 10, full: 12, length: 13, why: 14 };
const medias = new WeakMap(), working = new Set();
let gesture = false; /* the user has clicked or typed something: from then on a page may make sound by itself */
const ranges = list => { const r = Object.create(TimeRanges.prototype); rangeLists.set(r, list); return r; };
const rangeLists = new WeakMap();
class TimeRanges {
	constructor() { throw new TypeError("Illegal constructor"); }
	get length() { return rangeLists.get(this).length; }
	start(i) { const l = rangeLists.get(this); if (!(i >= 0 && i < l.length)) throw new DOMException("no such range", "IndexSizeError"); return l[i][0]; }
	end(i) { const l = rangeLists.get(this); if (!(i >= 0 && i < l.length)) throw new DOMException("no such range", "IndexSizeError"); return l[i][1]; }
}
const pairs = (id, lane) => { const v = N.video(V.buffered, id, lane) || [], out = []; for (let i = 0; i < v.length; i += 2) out.push([v[i] / 1e6, v[i + 1] / 1e6]); return out; };
const common = (a, b) => { const out = []; for (const x of a) for (const y of b) { const l = Math.max(x[0], y[0]), h = Math.min(x[1], y[1]); if (l < h) out.push([l, h]); } return out; };
/* what we can play: H.264 up to High and AAC-LC, in MP4 */
function plays(type) {
	const t = String(type).toLowerCase(), kind = t.split(";")[0].trim();
	if (!/^(video|audio)\/(mp4|x-m4v|x-m4a|m4a|quicktime)$/.test(kind)) return "";
	const number = name => { const m = new RegExp("[; ]" + name + "=\"?([\\d.]+)").exec(t); return m ? Number(m[1]) : 0; };
	if (number("width") > 1920 || number("height") > 1920 || number("framerate") > 61) return "";
	const light = /eotf="?([\w.-]+)/.exec(t);
	if (light && light[1] !== "bt709") return "";
	const m = /codecs="?([^"]*)/.exec(t);
	if (!m) return "maybe";
	for (const c of m[1].split(",")) if (!/^(avc[13]\.(42|4d|58|64)[0-9a-f]{2}([0-2][0-9a-f]|3[0-3])|mp4a\.40\.(2|02)|mp4a\.67)$/.test(c.trim())) return "";
	return "probably";
}
const mediaError = (code, message) => { const e = Object.create(MediaError.prototype); return define(e, { __proto__: null, code, message }); };
class MediaError { constructor() { throw new TypeError("Illegal constructor"); } }
for (const [i, n] of ["MEDIA_ERR_ABORTED", "MEDIA_ERR_NETWORK", "MEDIA_ERR_DECODE", "MEDIA_ERR_SRC_NOT_SUPPORTED"].entries()) MediaError[n] = MediaError.prototype[n] = i + 1;
function mediaOf(e) {
	let m = medias.get(e);
	if (!m) medias.set(e, m = { e, id: 0, src: "", ready: 0, net: 0, paused: true, ended: false, duration: NaN, w: 0, h: 0, volume: 1, muted: e.hasAttribute("muted"), rate: 1, seeking: false, now: 0, error: null, waiting: [], source: null, told: 0, running: false, shown: 0, dropped: 0, serial: 0, auto: true, tracks: null, asked: false });
	return m;
}
const tell = (m, type) => {
	const event = new Event(type), before = m.e["on" + type];
	m.e.dispatchEvent(event);
	if (typeof before === "function" && Object.hasOwn(m.e, "on" + type)) guard(before, m.e, event);
	else if (before === undefined && attr(m.e, "on" + type)) guard(() => (0, eval)("(function(event){" + attr(m.e, "on" + type) + "\n})").call(m.e, event));
};
const settle = (m, error) => { const list = m.waiting; m.waiting = []; for (const [yes, no] of list) error ? no(error) : yes(); };
const loud = m => m.id && N.video(V.volume, m.id, m.muted ? 0 : Math.round(m.volume * 100));
function unload(m) {
	if (m.id) N.video(V.close, m.e);
	if (m.source) { const s = m.source; m.source = null; closeSource(s); }
	working.delete(m);
	const was = m.ready;
	Object.assign(m, { id: 0, ready: 0, net: 0, ended: false, duration: NaN, w: 0, h: 0, seeking: false, now: 0, error: null, running: false, serial: 0, src: "", first: false });
	if (was > 0) tell(m, "emptied");
}
function choose(e) {
	const own = attr(e, "src");
	if (own !== null) return own === "" ? "" : N.join(document.baseURI, own) || "";
	for (const s of e.querySelectorAll("source")) { const type = attr(s, "type"); if (attr(s, "src") && (!type || plays(type))) return N.join(document.baseURI, attr(s, "src")) || ""; }
	return e.querySelector("source") ? "" : null;
}
function failed(m, code, why) {
	m.error = mediaError(code, why); m.net = 3; m.asked = false;
	settle(m, new DOMException(why, "NotSupportedError"));
	tell(m, "error");
}
function open(e) {
	const m = mediaOf(e), src = choose(e);
	unload(m);
	if (src === null) return m;
	m.src = src; m.net = 2; m.auto = true;
	const blob = src.startsWith("blob:") ? blobs.get(src) : null;
	later(() => {
		if (m.src !== src || m.id) return;
		tell(m, "loadstart");
		if (blob instanceof MediaSource) {
			m.id = N.video(V.live, e);
			if (m.id > 0) { m.source = blob; openSource(blob, m); }
		} else if (/^https?:/.test(src)) m.id = N.video(V.url, e, src);
		if (!(m.id > 0)) { m.id = 0; failed(m, 4, "this browser cannot play " + (src.length > 100 ? src.slice(0, 100) : src || "this")); return; }
		loud(m);
		working.add(m);
		watch();
		if (!m.paused) N.video(V.play, m.id, 1);
	});
	return m;
}
let watching = null;
function watch() { if (!watching && working.size > 0) watching = setInterval(() => { for (const m of [...working]) guard(step, null, m); if (working.size === 0) { clearInterval(watching); watching = null; } }, 40); }
function step(m) {
	const s = N.video(V.status, m.id);
	if (!s) return;
	const [serial, w, h, now, length, flags, , shown, dropped] = s, known = flags & 1, enough = flags & 128;
	m.shown = shown; m.dropped = dropped;
	if (flags & 2) { const why = N.video(V.why, m.id); working.delete(m); failed(m, m.ready > 0 ? 3 : 4, why || "cannot be played"); return; }
	if (!known) return;
	m.now = now / 1e6;
	const duration = m.source ? sourceOf(m.source).duration : length > 0 ? length / 1e6 : NaN;
	if (duration !== m.duration && !(isNaN(duration) && isNaN(m.duration))) { m.duration = duration; tell(m, "durationchange"); }
	if (w !== m.w || h !== m.h) { m.w = w; m.h = h; if (m.ready > 0) tell(m, "resize"); }
	if (m.ready < 1) { m.ready = 1; tell(m, "loadedmetadata"); if (m.id === 0) return; }
	if (m.ready < 2 && (serial > 0 || enough)) { m.ready = 2; if (!m.first) { m.first = true; tell(m, "loadeddata"); } if (m.id === 0) return; }
	if (m.ready >= 2 && m.ready < 4 && enough) {
		m.ready = 4; tell(m, "canplay"); tell(m, "canplaythrough");
		if (m.auto && m.paused && m.e.hasAttribute("autoplay") && (gesture || m.muted)) { m.paused = false; tell(m, "play"); if (m.id) N.video(V.play, m.id, 1); }
	}
	if (m.id === 0) return;
	if (m.seeking && !(flags & 32) && (enough || m.serial !== serial)) { m.seeking = false; tell(m, "timeupdate"); tell(m, "seeked"); }
	m.serial = serial;
	const running = !m.paused && !(flags & 16) && !!(flags & 4);
	if (running && !m.running) { m.running = true; settle(m); tell(m, "playing"); }
	if (!running && m.running && !(flags & 8)) { m.running = false; if (!m.paused && !m.seeking) { m.ready = 2; tell(m, "waiting"); } }
	if ((flags & 8) && !m.ended) {
		if (m.e.hasAttribute("loop")) { N.video(V.seek, m.id, 0); N.video(V.play, m.id, 1); return; }
		m.ended = true; m.running = false;
		if (!isNaN(m.duration)) m.now = m.duration;
		tell(m, "timeupdate");
		if (!m.paused) { m.paused = true; tell(m, "pause"); }
		tell(m, "ended");
		return;
	}
	if (Math.abs(m.now - m.told) >= 0.25) { m.told = m.now; tell(m, "timeupdate"); if (!m.source && !(flags & 64)) tell(m, "progress"); }
}
function play(m) {
	if (!gesture && !m.muted) return Promise.reject(new DOMException("play() needs a click or a key first, or no sound", "NotAllowedError"));
	if (m.error) return Promise.reject(new DOMException(m.error.message, "NotSupportedError"));
	if (!m.src) open(m.e);
	m.auto = false;
	if (m.ended) { m.ended = false; if (m.id) N.video(V.seek, m.id, 0); }
	if (m.paused) { m.paused = false; later(() => { tell(m, "play"); if (m.ready < 3) tell(m, "waiting"); }); }
	if (m.id) N.video(V.play, m.id, 1);
	return m.running ? Promise.resolve() : new Promise((yes, no) => m.waiting.push([yes, no]));
}
function pause(m) {
	m.auto = false;
	if (m.paused) return;
	m.paused = true; m.running = false;
	if (m.id) N.video(V.play, m.id, 0);
	later(() => { tell(m, "timeupdate"); tell(m, "pause"); });
	settle(m, new DOMException("pause() was called before it could play", "AbortError"));
}
function seek(m, t) {
	t = Number(t);
	if (!Number.isFinite(t)) throw new TypeError("not a time");
	if (!m.id) { m.now = t; return; }
	t = Math.max(0, isNaN(m.duration) ? t : Math.min(t, m.duration));
	m.now = m.told = t; m.ended = false; m.seeking = true;
	if (m.ready > 1) m.ready = 1;
	N.video(V.seek, m.id, t * 1e6);
	if (!m.paused) N.video(V.play, m.id, 1);
	later(() => tell(m, "seeking"));
}
/* the controls that video_myos.c draws */
function press(e, x, y) {
	const m = mediaOf(e), r = e.getBoundingClientRect(), px = x - r.left, line = r.width - 130;
	if (y > r.bottom - 36 && px > 34 && px < 46 + line && m.duration > 0) { seek(m, (px - 40) / line * m.duration); return; }
	if (y > r.bottom - 36 && px > 46 + line) return;
	if (m.paused) play(m).catch(() => {}); else pause(m);
}
if (!P.HTMLMediaElement) P.HTMLMediaElement = Object.create(P.HTMLElement);
for (const n of ["HTMLVideoElement", "HTMLAudioElement"]) { Object.setPrototypeOf(P[n], P.HTMLMediaElement); reflect(P[n], ["width", "height"], "number"); }
reflect(P.HTMLVideoElement, ["poster"], "url"), reflect(P.HTMLVideoElement, ["playsInline"], "bool");
reflect(P.HTMLMediaElement, ["autoplay", "loop", "controls"], "bool"), reflect(P.HTMLMediaElement, ["preload", "crossOrigin"], "text");
const setAttr = (e, n, v) => e.setAttribute(n, v);
define(P.HTMLMediaElement, {
	get src() { const s = attr(this, "src"); return s === null ? "" : s === "" ? "" : N.join(document.baseURI, s) || s; }, set src(v) { setAttr(this, "src", String(v)); open(this); },
	get currentSrc() { return mediaOf(this).src; }, get srcObject() { return null; }, set srcObject(v) { if (v !== null) throw new TypeError("not supported"); },
	load() { const m = mediaOf(this); m.paused = true; settle(m, new DOMException("a new load", "AbortError")); open(this); },
	play() { return play(mediaOf(this)); }, pause() { pause(mediaOf(this)); }, canPlayType(t) { return plays(t); },
	get paused() { return mediaOf(this).paused; }, get ended() { return mediaOf(this).ended; }, get seeking() { return mediaOf(this).seeking; }, get error() { return mediaOf(this).error; },
	get readyState() { return mediaOf(this).ready; }, get networkState() { return mediaOf(this).net; }, get duration() { return mediaOf(this).duration; },
	get currentTime() { const m = mediaOf(this); if (m.id && m.running) { const s = N.video(V.status, m.id); if (s) m.now = s[3] / 1e6; } return m.now; }, set currentTime(t) { seek(mediaOf(this), t); }, fastSeek(t) { seek(mediaOf(this), t); },
	get volume() { return mediaOf(this).volume; }, set volume(v) { v = Number(v); if (!(v >= 0 && v <= 1)) throw new DOMException("volume is 0 to 1", "IndexSizeError"); const m = mediaOf(this); if (m.volume === v) return; m.volume = v; loud(m); later(() => tell(m, "volumechange")); },
	get muted() { return mediaOf(this).muted; }, set muted(v) { const m = mediaOf(this); if (m.muted === !!v) return; m.muted = !!v; loud(m); later(() => tell(m, "volumechange")); },
	get defaultMuted() { return this.hasAttribute("muted"); }, set defaultMuted(v) { this.toggleAttribute("muted", !!v); },
	get playbackRate() { return mediaOf(this).rate; }, set playbackRate(v) { const m = mediaOf(this); if (m.rate !== Number(v)) { m.rate = 1; later(() => tell(m, "ratechange")); } }, defaultPlaybackRate: 1, preservesPitch: true,
	get buffered() { const m = mediaOf(this); if (!m.id) return ranges([]); if (m.source) return ranges(bufferedOf(m.source)); const v = pairs(m.id, 0), a = pairs(m.id, 1); return ranges(v.length && a.length ? common(v, a) : v.length ? v : a); },
	get seekable() { const m = mediaOf(this); return ranges(m.duration > 0 && m.duration < Infinity ? [[0, m.duration]] : []); }, get played() { const m = mediaOf(this); return ranges(m.now > 0 ? [[0, m.now]] : []); },
	get textTracks() { const m = mediaOf(this); return m.tracks || (m.tracks = define(new EventTarget(), { __proto__: null, length: 0, getTrackById: () => null, [Symbol.iterator]: () => [][Symbol.iterator]() })); }, addTextTrack(kind, label = "", language = "") { return define(new EventTarget(), { __proto__: null, kind, label, language, mode: "disabled", cues: null, activeCues: null, addCue() {}, removeCue() {} }); },
	get mediaKeys() { return null; }, setMediaKeys() { return Promise.reject(new DOMException("no protected media here", "NotSupportedError")); }, get sinkId() { return ""; }, disableRemotePlayback: true, captureStream() { throw new DOMException("not supported", "NotSupportedError"); }
});
/* <video src> that came by innerHTML or appendChild, <source> put into one, src set as an attribute */
function wakeMedia(n) {
	const list = /^(VIDEO|AUDIO)$/.test(n.nodeName) ? [n] : n.nodeName === "SOURCE" ? (n.parentNode && /^(VIDEO|AUDIO)$/.test(n.parentNode.nodeName) ? [n.parentNode] : []) : n.querySelectorAll("video,audio");
	for (const e of list) { const m = mediaOf(e); if (!m.src && !m.id && choose(e)) open(e); }
}
for (const n of ["HTMLVideoElement", "HTMLAudioElement"]) define(P[n], { setAttribute(name, value) { P.Element.setAttribute.call(this, name, value); if (String(name).toLowerCase() === "src") open(this); } });
define(P.HTMLVideoElement, {
	get videoWidth() { const m = mediaOf(this); return m.ready > 0 ? m.w : 0; }, get videoHeight() { const m = mediaOf(this); return m.ready > 0 ? m.h : 0; }, disablePictureInPicture: true,
	getVideoPlaybackQuality() { const m = mediaOf(this); return { creationTime: performance.now(), totalVideoFrames: m.shown + m.dropped, droppedVideoFrames: m.dropped, corruptedVideoFrames: 0 }; },
	requestPictureInPicture() { return Promise.reject(new DOMException("not supported", "NotSupportedError")); }
});
for (const [i, n] of ["HAVE_NOTHING", "HAVE_METADATA", "HAVE_CURRENT_DATA", "HAVE_FUTURE_DATA", "HAVE_ENOUGH_DATA"].entries()) P.HTMLMediaElement[n] = i;
for (const [i, n] of ["NETWORK_EMPTY", "NETWORK_IDLE", "NETWORK_LOADING", "NETWORK_NO_SOURCE"].entries()) P.HTMLMediaElement[n] = i;

/* Media Source Extensions: the page loads the pieces itself and hands them over */
const sources = new WeakMap(), buffers = new WeakMap();
const sourceOf = s => sources.get(s), bufferOf = b => buffers.get(b);
const mediaListOf = items => Object.assign(define(new EventTarget(), { __proto__: null, get length() { return items.length; }, [Symbol.iterator]: () => items[Symbol.iterator](), item: i => items[i] || null }), {});
const refresh = list => { for (let i = 0; i < 4; i++) { if (i < list.items.length) list[i] = list.items[i]; else delete list[i]; } };
const makeList = () => { const items = [], l = mediaListOf(items); define(l, { __proto__: null, items }); return l; };
class MediaSource extends EventTarget {
	constructor() { super(); sources.set(this, { state: "closed", duration: NaN, all: makeList(), media: null, next: 0 }); define(this, { __proto__: null, onsourceopen: null, onsourceended: null, onsourceclose: null }); }
	get readyState() { return sourceOf(this).state; } get sourceBuffers() { return sourceOf(this).all; } get activeSourceBuffers() { return sourceOf(this).all; }
	get duration() { const s = sourceOf(this); return s.state === "closed" ? NaN : s.duration; }
	set duration(v) { const s = sourceOf(this); v = Number(v); if (!(v >= 0)) throw new TypeError("not a duration"); if (s.state !== "open" || s.all.items.some(b => b.updating)) throw new DOMException("not now", "InvalidStateError"); s.duration = v; N.video(V.length, s.media.id, v === Infinity ? 0 : v * 1e6); }
	addSourceBuffer(type) {
		const s = sourceOf(this);
		if (!type) throw new TypeError("no type");
		if (!plays(type)) throw new DOMException("cannot play " + type, "NotSupportedError");
		if (s.state !== "open") throw new DOMException("the source is not open", "InvalidStateError");
		if (s.next >= 4) throw new DOMException("too many", "QuotaExceededError");
		const b = new SourceBuffer(makeKey, this, s.next++, String(type));
		s.all.items.push(b); refresh(s.all);
		later(() => emit(s.all, new Event("addsourcebuffer")));
		return b;
	}
	removeSourceBuffer(b) { const s = sourceOf(this), i = s.all.items.indexOf(b); if (i < 0) throw new DOMException("not here", "NotFoundError"); bufferOf(b).gone = true; s.all.items.splice(i, 1); refresh(s.all); later(() => emit(s.all, new Event("removesourcebuffer"))); }
	endOfStream(error) { const s = sourceOf(this); if (s.state !== "open" || s.all.items.some(b => b.updating)) throw new DOMException("not now", "InvalidStateError"); s.state = "ended"; if (error) failed(s.media, error === "network" ? 2 : 3, "the page reports a " + error + " error"); else { N.video(V.full, s.media.id, 1); const all = bufferedOf(this); if (all.length) s.duration = Math.max(all[all.length - 1][1], isNaN(s.duration) || s.duration === Infinity ? 0 : 0); } later(() => emit(this, new Event("sourceended"))); }
	setLiveSeekableRange() {} clearLiveSeekableRange() {}
	static isTypeSupported(type) { return plays(type) !== "" && /^(video|audio)\/mp4/i.test(type); }
	static canConstructInDedicatedWorker = false;
}
const makeKey = {};
class SourceBuffer extends EventTarget {
	constructor(key, source, feed, type) {
		if (key !== makeKey) throw new TypeError("Illegal constructor");
		super();
		buffers.set(this, { source, feed, type, updating: false, offset: 0, from: 0, to: Infinity, gone: false, turn: 0 });
		define(this, { __proto__: null, mode: "segments", onupdatestart: null, onupdate: null, onupdateend: null, onerror: null, onabort: null });
	}
	get updating() { return bufferOf(this).updating; } get timestampOffset() { return bufferOf(this).offset; } set timestampOffset(v) { check(this); bufferOf(this).offset = Number(v); }
	get appendWindowStart() { return bufferOf(this).from; } set appendWindowStart(v) { check(this); bufferOf(this).from = Number(v); } get appendWindowEnd() { return bufferOf(this).to; } set appendWindowEnd(v) { check(this); bufferOf(this).to = Number(v); }
	get buffered() { const b = bufferOf(this), s = sourceOf(b.source); if (b.gone || !s.media) throw new DOMException("removed", "InvalidStateError"); return ranges(lanesOf(b, s)); }
	get audioTracks() { return mediaListOf([]); } get videoTracks() { return mediaListOf([]); } get textTracks() { return mediaListOf([]); }
	appendBuffer(data) {
		const b = check(this), s = sourceOf(b.source);
		const bytes = ArrayBuffer.isView(data) ? data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength) : data instanceof ArrayBuffer ? data.slice(0) : null;
		if (!bytes) throw new TypeError("not a buffer");
		if (s.state === "ended") { s.state = "open"; N.video(V.full, s.media.id, 0); later(() => emit(b.source, new Event("sourceopen"))); }
		/* the page is asked to throw something away before it hands over more */
		const done = N.video(V.append, s.media.id, b.feed, bytes, b.offset * 1e6, b.from * 1e6, b.to === Infinity ? Infinity : b.to * 1e6);
		if (done === 2) throw new DOMException("the buffer is full", "QuotaExceededError");
		work(this, b, () => { if (done !== 0) { emit(this, new Event("error")); if (s.media) failed(s.media, 3, "damaged media data"); return false; } });
	}
	remove(from, to) {
		const b = check(this), s = sourceOf(b.source);
		from = Number(from); to = Number(to);
		if (!(from >= 0) || !(to > from)) throw new TypeError("not a range");
		for (const lane of kindsOf(b)) N.video(V.remove, s.media.id, lane, from * 1e6, to === Infinity ? Infinity : to * 1e6);
		work(this, b, () => {});
	}
	abort() { const b = bufferOf(this), s = sourceOf(b.source); if (b.gone || s.state !== "open") throw new DOMException("the source is not open", "InvalidStateError"); if (b.updating) { b.updating = false; b.turn++; emit(this, new Event("abort")); emit(this, new Event("updateend")); } b.from = 0; b.to = Infinity; }
	changeType(type) { const b = check(this); if (!plays(type)) throw new DOMException("cannot play " + type, "NotSupportedError"); b.type = String(type); }
}
const kindsOf = b => { const t = b.type.toLowerCase(), v = /avc/.test(t) || !/codecs/.test(t) && t.startsWith("video"), a = /mp4a/.test(t) || !/codecs/.test(t) && t.startsWith("audio"); return [...(v ? [0] : []), ...(a ? [1] : [])]; };
const lanesOf = (b, s) => { const l = kindsOf(b).map(k => pairs(s.media.id, k)); return l.length === 2 ? common(l[0], l[1]) : l[0] || []; };
const bufferedOf = source => { const s = sourceOf(source); if (!s.media) return []; const l = s.all.items.map(b => lanesOf(bufferOf(b), s)); return l.length === 0 ? [] : l.reduce(common); };
const check = buffer => { const b = bufferOf(buffer); if (b.gone || !sourceOf(b.source).media) throw new DOMException("the buffer was removed", "InvalidStateError"); if (b.updating) throw new DOMException("still busy", "InvalidStateError"); return b; };
function work(buffer, b, after) {
	const turn = ++b.turn;
	b.updating = true;
	later(() => { if (b.turn === turn) emit(buffer, new Event("updatestart")); });
	setTimeout(() => { if (b.turn !== turn) return; b.updating = false; if (after() !== false) emit(buffer, new Event("update")); emit(buffer, new Event("updateend")); }, 0);
}
function openSource(source, m) { const s = sourceOf(source); s.media = m; s.state = "open"; emit(source, new Event("sourceopen")); }
function closeSource(source) { const s = sourceOf(source); s.state = "closed"; s.media = null; for (const b of s.all.items) bufferOf(b).gone = true; s.all.items.length = 0; refresh(s.all); later(() => emit(source, new Event("sourceclose"))); }

const templates = new WeakMap();
define(P.HTMLTemplateElement, { get content() { let f = templates.get(this); if (!f) { f = document.createDocumentFragment(); if (this.nodeName === "TEMPLATE") for (const n of [...this.childNodes]) native.append.call(f, n); templates.set(this, f); } return f; } });
define(P.HTMLTemplateElement, { get innerHTML() { return inner(this.content); }, set innerHTML(v) { const f = this.content; for (const n of [...f.childNodes]) native.remove.call(f, n); native.append.call(f, parseFor(v)); } });
define(P.HTMLDialogElement, { get open() { return this.hasAttribute("open"); }, set open(v) { this.toggleAttribute("open", !!v); }, returnValue: "", show() { this.open = true; }, showModal() { this.open = true; }, close(v) { if (!this.open) return; this.open = false; if (v !== undefined) this.returnValue = String(v); fire(this, "close"); } });
define(P.HTMLDetailsElement, { get open() { return this.hasAttribute("open"); }, set open(v) { const was = this.open; this.toggleAttribute("open", !!v); if (was !== !!v) later(() => fire(this, "toggle")); } });

const sheets = new WeakMap();
function sheetOf(element) {
	let s = sheets.get(element);
	if (!s) {
		const rules = [];
		s = { ownerNode: element, href: element.href || null, disabled: false, media: listOf([]), title: null, type: "text/css", parentStyleSheet: null, cssRules: rules, rules,
			insertRule(text, at = 0) { rules.splice(at, 0, { cssText: text, type: 1 }); element.appendChild(document.createTextNode("\n" + text)); return at; },
			deleteRule(at) { rules.splice(at, 1); }, addRule(sel, text) { this.insertRule(sel + "{" + text + "}", rules.length); return -1; }, replaceSync(text) { element.textContent = text; }, replace(text) { element.textContent = text; return Promise.resolve(s); } };
		sheets.set(element, s);
	}
	return s;
}
/* sheets made by scripts: each place that adopts one gets a <style> of its own */
class CSSStyleSheet {
	#text = ""; #at = new Set();
	constructor() { this.cssRules = this.rules = []; this.media = listOf([]); this.disabled = false; }
	#show() { for (const s of this.#at) s.textContent = this.#text; }
	insertRule(t, at = 0) { this.cssRules.splice(at, 0, { cssText: t }); this.#text += "\n" + t; this.#show(); return at; } deleteRule(at) { this.cssRules.splice(at, 1); }
	replaceSync(t) { this.#text = String(t); this.#show(); } replace(t) { this.replaceSync(t); return Promise.resolve(this); }
	_in(root) { const s = native.createElement.call(document, "style"); s.textContent = this.#text; (root === document ? document.head || document.documentElement : root).appendChild(s); this.#at.add(s); return () => { this.#at.delete(s); s.remove(); }; }
}
made.add("CSSStyleSheet");
define(window, { __proto__: null, CSSStyleSheet });
const adopted = new WeakMap();
const adopting = { get adoptedStyleSheets() { const a = adopted.get(this); return a ? a.list : []; }, set adoptedStyleSheets(list) { const a = adopted.get(this); if (a) for (const end of a.ends) end(); list = [...list]; adopted.set(this, { list, ends: list.map(s => s._in(this)) }); } };
/* The styles of a shadow root are for its inside only: "p { }" becomes "[data-shadow="3"] p { }" */
function scoped(css, inside, host) {
	let out = "", i = 0;
	const skip = (from, end) => { let depth = 0; for (let k = from; k < css.length; k++) { const c = css[k]; if (c === "\\") { k++; continue; } if (c === '"' || c === "'") { k = css.indexOf(c, k + 1); if (k < 0) return css.length; continue; } if (depth === 0 && end.includes(c)) return k; if ("({[".includes(c)) depth++; else if (")}]".includes(c)) depth--; } return css.length; };
	css = css.replace(/\/\*[\s\S]*?\*\//g, "");
	while (i < css.length) {
		const open = skip(i, "{;"), head = css.slice(i, open).trim();
		if (css[open] !== "{") { if (head) out += head + ";"; i = open + 1; continue; }
		const close = skip(open + 1, "}"), body = css.slice(open + 1, close);
		if (/^@(media|supports|layer|container)/.test(head)) out += head + "{" + scoped(body, inside, host) + "}";
		else if (head[0] === "@") out += head + "{" + body + "}";
		else out += head.split(/,(?![^(]*\))/).map(s => { s = s.trim(); return /^:host/.test(s) ? s.replace(/^:host(?:-context)?(?:\(([^)]*)\))?/, (all, more) => host + (more || "")) : s.startsWith("::slotted") ? host + " > " + s.replace(/^::slotted\(([^)]*)\)/, "$1") : inside + " " + s; }).join(",") + "{" + body + "}";
		i = close + 1;
	}
	return out;
}
let shadowCount = 0;
/* <slot>: the children of a component stay where they are, but the ones whose slot is not shown must not be seen */
const hosts = new Set();
let slotting = false;
function slotsLater() {
	if (shadowCount === 0 || slotting) return;
	slotting = true;
	later(() => {
		slotting = false;
		for (const host of hosts) {
			const root = shadows.get(host), slots = new Map();
			if (!inside(host)) continue;
			for (const s of N.select(root, "slot", true)) { let shown = true; for (let e = s; e && e !== root; e = e.parentNode) if (native.hasAttribute.call(e, "hidden")) shown = false; slots.set(attr(s, "name") || "", shown); }
			for (let c = host.firstChild; c; c = c.nextSibling) if (c !== root && c.nodeType === 1) { const on = slots.get(attr(c, "slot") || "") === true, was = !native.hasAttribute.call(c, "data-unslotted"); if (on !== was) on ? native.removeAttribute.call(c, "data-unslotted") : native.setAttribute.call(c, "data-unslotted", ""); }
		}
	});
}
const scopedText = new WeakMap();
function scopeStyles(node) {
	if (shadowCount === 0) return;
	for (const s of node.nodeName === "STYLE" ? [node] : node.nodeType === 1 && node.firstChild ? N.select(node, "style", true) : []) {
		const root = s.closest("[data-shadow]"), text = s.textContent;
		if (!root || scopedText.get(s) === text) continue;
		const id = attr(root, "data-shadow"), next = scoped(text, `[data-shadow="${id}"]`, `[data-shadow-host="${id}"]`);
		scopedText.set(s, next);
		s.textContent = next;
	}
}

/* forms */
const fields = "button,fieldset,input,object,output,select,textarea";
const owner = { get form() { const id = attr(this, "form"); return id ? document.getElementById(id) : this.closest("form"); }, get labels() { return listOf([...(this.id ? document.querySelectorAll("label[for=" + JSON.stringify(this.id) + "]") : []), ...[this.closest("label")].filter(Boolean)]); },
	checkValidity() { return !(this.hasAttribute("required") && !this.value); }, reportValidity() { return this.checkValidity(); }, setCustomValidity() {}, willValidate: true, validationMessage: "",
	get validity() { const valueMissing = this.hasAttribute("required") && !this.value; return { valid: !valueMissing, valueMissing, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false, customError: false, badInput: false, rangeOverflow: false, rangeUnderflow: false, stepMismatch: false }; },
	select() {}, setSelectionRange() {}, setRangeText() {}, selectionStart: 0, selectionEnd: 0, selectionDirection: "none" };
for (const n of ["HTMLInputElement", "HTMLSelectElement", "HTMLTextAreaElement", "HTMLButtonElement", "HTMLFieldSetElement", "HTMLOutputElement"]) if (P[n]) define(P[n], owner);
for (const n of ["HTMLInputElement", "HTMLTextAreaElement", "HTMLSelectElement"]) { reflect(P[n], ["placeholder", "autocomplete", "name"], "text"), reflect(P[n], ["required", "disabled", "readOnly", "multiple"], "bool"); }
reflect(P.HTMLInputElement, ["min", "max", "step", "pattern", "accept"], "text");
define(P.HTMLInputElement, { get type() { const t = (attr(this, "type") || "text").toLowerCase(); return t; }, set type(v) { this.setAttribute("type", v); }, get files() { return listOf([]); }, get valueAsNumber() { return parseFloat(this.value); }, set valueAsNumber(v) { this.value = String(v); }, indeterminate: false, stepUp() { this.valueAsNumber++; }, stepDown() { this.valueAsNumber--; } });
define(P.HTMLButtonElement, { get type() { return (attr(this, "type") || "submit").toLowerCase(); }, set type(v) { this.setAttribute("type", v); }, get value() { return attr(this, "value") || ""; }, set value(v) { this.setAttribute("value", v); } });
reflect(P.HTMLButtonElement, ["name"], "text"), reflect(P.HTMLButtonElement, ["disabled"], "bool");
if (P.HTMLLabelElement) { reflect(P.HTMLLabelElement, ["htmlFor"], "text"); define(P.HTMLLabelElement, { get control() { return this.htmlFor ? document.getElementById(this.htmlFor) : this.querySelector(fields); } }); }
const options = s => Array.from(s.querySelectorAll("option"));
define(P.HTMLSelectElement, {
	get options() { const o = listOf(options(this)); Object.defineProperty(o, "selectedIndex", { get: () => this.selectedIndex }); return o; }, get length() { return options(this).length; },
	get selectedIndex() { const o = options(this), i = o.findIndex(x => x.selected); return i >= 0 ? i : o.length && !this.multiple ? 0 : -1; }, set selectedIndex(v) { options(this).forEach((o, i) => { o.selected = i === v; }); },
	get selectedOptions() { return listOf(options(this).filter(o => o.selected)); },
	get value() { const o = options(this)[this.selectedIndex]; return o ? o.value : ""; }, set value(v) { this.selectedIndex = options(this).findIndex(o => o.value === String(v)); },
	add(o, before) { this.insertBefore(o, typeof before === "number" ? options(this)[before] : before || null); }, item(i) { return options(this)[i] || null; }, get type() { return this.multiple ? "select-multiple" : "select-one"; }
});
define(P.HTMLOptionElement, { get value() { const v = attr(this, "value"); return v === null ? this.text : v; }, set value(v) { this.setAttribute("value", v); }, get text() { return this.textContent.trim().replace(/\s+/g, " "); }, set text(v) { this.textContent = v; }, get index() { const s = this.closest("select"); return s ? options(s).indexOf(this) : 0; }, get label() { return attr(this, "label") || this.text; } });
let submitting = null;
define(P.HTMLFormElement, {
	get elements() { const all = Array.from(this.querySelectorAll(fields)), l = listOf(all); for (const e of all) for (const n of [e.id, attr(e, "name")]) if (n && !(n in l)) Object.defineProperty(l, n, { value: e, configurable: true }); return l; },
	get length() { return this.elements.length; },
	submit() { send(this, null); },
	requestSubmit(button) { submitting = button || null; if (this.dispatchEvent(new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter: submitting }))) send(this, button); submitting = null; },
	reset() { if (!this.dispatchEvent(new Event("reset", { bubbles: true, cancelable: true }))) return; for (const e of this.elements) { if ("defaultValue" in e && !/^(checkbox|radio|submit|button)$/.test(e.type)) e.value = e.defaultValue; if ("defaultChecked" in e) e.checked = e.defaultChecked; } },
	checkValidity() { return this.elements.every(e => !e.checkValidity || e.checkValidity()); }, reportValidity() { return this.checkValidity(); }
});
reflect(P.HTMLFormElement, ["name", "autocomplete", "target", "enctype"], "text"), reflect(P.HTMLFormElement, ["noValidate"], "bool");
define(P.HTMLFormElement, { get action() { const a = attr(this, "action"); return N.join(document.baseURI, a || "") || document.URL; }, set action(v) { this.setAttribute("action", v); }, get method() { return (attr(this, "method") || "get").toLowerCase(); }, set method(v) { this.setAttribute("method", v); } });
/* a form the page came with is sent by NetSurf, one that a script made here */
function send(form, button) {
	if (!button && N.submit(form)) return;
	const text = new URLSearchParams([...new FormData(form, button)].map(([k, v]) => [k, v instanceof Blob ? v.name : v])).toString();
	const action = (button && attr(button, "formaction") && N.join(document.baseURI, attr(button, "formaction"))) || form.action;
	if (form.method === "post") N.post(action, text);
	else { const u = new URL(action); u.search = text; N.go(u.href, false); }
}
const table = P.HTMLTableElement;
define(table, { get rows() { return listOf(Array.from(this.querySelectorAll("tr"))); }, get tBodies() { return listOf(elements(this).filter(e => tagOf(e) === "tbody")); }, insertRow(at = -1) { const r = document.createElement("tr"), all = this.rows, body = this.tBodies[0] || this; if (at < 0 || at >= all.length) body.appendChild(r); else all[at].before(r); return r; }, deleteRow(at) { const r = this.rows.at(at); if (r) r.remove(); } });
if (P.HTMLTableRowElement) define(P.HTMLTableRowElement, { get cells() { return listOf(elements(this)); }, insertCell(at = -1) { const c = document.createElement("td"), all = this.cells; if (at < 0 || at >= all.length) this.appendChild(c); else all[at].before(c); return c; }, get rowIndex() { const t = this.closest("table"); return t ? Array.from(t.querySelectorAll("tr")).indexOf(this) : -1; } });

/* class lists */
function tokens(e, name) {
	const read = () => [...new Set((attr(e, name) || "").split(/\s+/).filter(Boolean))], write = l => { const s = l.join(" "); if (s !== (attr(e, name) || "")) e.setAttribute(name, s); };
	const check = t => { t = String(t); if (t === "" || /\s/.test(t)) throw new DOMException("bad token", t === "" ? "SyntaxError" : "InvalidCharacterError"); return t; };
	const api = {
		get length() { return read().length; }, get value() { return attr(e, name) || ""; }, set value(v) { e.setAttribute(name, v); },
		item: i => read()[i] ?? null, contains: t => read().includes(String(t)),
		add(...t) { write([...new Set([...read(), ...t.map(check)])]); }, remove(...t) { t = t.map(check); write(read().filter(x => !t.includes(x))); },
		toggle(t, force) { t = check(t); const has = read().includes(t), on = force === undefined ? !has : !!force; if (on !== has) on ? api.add(t) : api.remove(t); return on; },
		replace(a, b) { const l = read(), i = l.indexOf(check(a)); if (i < 0) return false; l[i] = check(b); write([...new Set(l)]); return true; },
		supports: () => true, toString: () => attr(e, name) || "", forEach(f, self) { read().forEach((t, i) => f.call(self, t, i, api)); },
		entries: () => read().entries(), keys: () => read().keys(), values: () => read().values(), [Symbol.iterator]: () => read()[Symbol.iterator]()
	};
	return new Proxy(api, { get: (t, k) => typeof k === "string" && /^\d+$/.test(k) ? read()[k] : t[k] });
}
const classes = new WeakMap();
define(ElementP, { get classList() { let l = classes.get(this); if (!l) classes.set(this, l = tokens(this, "class")); return l; }, set classList(v) { this.className = v; },
	get className() { return attr(this, "class") || ""; }, set className(v) { this.setAttribute("class", v); }, get id() { return attr(this, "id") || ""; }, set id(v) { this.setAttribute("id", v); } });
for (const n of ["NodeList", "HTMLCollection", "NamedNodeMap"]) if (P[n]) {
	define(P[n], { [Symbol.iterator]: function* () { for (let i = 0; i < this.length; i++) yield this.item(i); }, forEach(f, self) { for (let i = 0; i < this.length; i++) f.call(self, this.item(i), i, this); },
		entries() { return Array.from(this).entries(); }, keys() { return Array.from(this).keys(); }, values() { return Array.from(this).values(); } });
}

/* ---------- the document ---------- */

let state = "loading", cookieDescriptor = Object.getOwnPropertyDescriptor(DocumentP, "cookie");
define(DocumentP, {
	get readyState() { return state; }, get URL() { return location.href; }, get documentURI() { return location.href; }, get domain() { return location.hostname; }, set domain(v) {}, get referrer() { return ""; },
	get baseURI() { return N.base(); }, get defaultView() { return window; }, get compatMode() { return "CSS1Compat"; }, get characterSet() { return "UTF-8"; }, get charset() { return "UTF-8"; }, get contentType() { return "text/html"; },
	get visibilityState() { return "visible"; }, get hidden() { return false; }, hasFocus() { return true; }, get designMode() { return "off"; }, get fullscreenElement() { return null; }, get pictureInPictureElement() { return null; },
	get activeElement() { return active && inside(active) ? active : document.body; }, get currentScript() { return N.currentScript(); }, get scrollingElement() { return document.documentElement; },
	get title() { const t = document.querySelector("title"); return t ? t.textContent.trim().replace(/\s+/g, " ") : ""; },
	set title(v) { let t = document.querySelector("title"); if (!t) { if (!document.head) return; t = document.head.appendChild(document.createElement("title")); } t.textContent = v; N.title(String(v)); },
	createElement(name, how) {
		name = String(name);
		if (!/^[A-Za-z_:\u0080-\uFFFF][^\s/>\0]*$/.test(name)) throw new DOMException("'" + name + "' is not a tag name", "InvalidCharacterError");
		const e = native.createElement.call(this, name), d = registry.size > 0 && registry.get(name.toLowerCase());
		if (d) upgrade(e, d);
		return e;
	},
	createElementNS(ns, name) { return this.createElement(String(name).replace(/^.*:/, "")); },
	createComment(s) { return N.comment(String(s)); },
	createAttribute(name) { return new Attr(attrKey, String(name).toLowerCase(), null); },
	createEvent(kind) { const e = native.createEvent.call(document, "Event"), C = window[/^(Custom|Mouse|Keyboard|UI|Focus)Events?$/.test(kind) ? String(kind).replace(/s$/, "") : "Event"]; if (C) Object.setPrototypeOf(e, C.prototype); return e; },
	createRange() { return new Range(); },
	createTreeWalker(root, show = 0xFFFFFFFF, filter = null) { return new TreeWalker(root, show, filter); },
	createNodeIterator(root, show = 0xFFFFFFFF, filter = null) { const w = new TreeWalker(root, show, filter); let first = true; return { root, nextNode() { if (first) { first = false; if (w._accept(root) === 1) return root; } return w.nextNode(); }, previousNode: () => w.previousNode(), detach() {} }; },
	importNode(node, deep) { return node.cloneNode(deep); }, adoptNode(node) { if (node.parentNode) node.parentNode.removeChild(node); return node; },
	getElementsByClassName: ElementP.getElementsByClassName,
	getElementsByName(name) { return listOf(select(this, "[name=" + JSON.stringify(String(name)) + "]", true)); },
	elementFromPoint(x, y) { return document.body; }, elementsFromPoint() { return [document.body, document.documentElement].filter(Boolean); }, getSelection() { return selection; }, execCommand() { return false; }, queryCommandSupported() { return false; }, exitFullscreen() { return Promise.resolve(); },
	get forms() { return listOf(select(document, "form", true)); }, get images() { return listOf(select(document, "img", true)); }, get links() { return listOf(select(document, "a[href],area[href]", true)); }, get scripts() { return listOf(select(document, "script", true)); }, get anchors() { return listOf(select(document, "a[name]", true)); }, get embeds() { return listOf([]); }, get all() { return listOf(select(document, "*", true)); },
	get styleSheets() { return listOf(select(document, "style,link[rel~=stylesheet]", true).map(sheetOf)); }, get doctype() { return { name: "html", publicId: "", systemId: "", nodeType: 10 }; },
	fonts: define(new EventTarget(), { __proto__: null, ready: Promise.resolve(), status: "loaded", load: () => Promise.resolve([]), check: () => true, add() {}, delete() {}, forEach() {}, size: 0, [Symbol.iterator]: () => [][Symbol.iterator]() }),
	get cookie() { return cookieDescriptor.get.call(this) || ""; }, set cookie(v) { cookieDescriptor.set.call(this, String(v)); },
	open() { return this; }, close() {}, startViewTransition(f) { const p = Promise.resolve().then(f); return { finished: p, ready: p, updateCallbackDone: p, skipTransition() {} }; }
});
Object.defineProperty(DocumentP, "adoptedStyleSheets", Object.getOwnPropertyDescriptor(adopting, "adoptedStyleSheets"));
class TreeWalker {
	constructor(root, whatToShow, filter) { Object.assign(this, { root, whatToShow, filter, currentNode: root }); }
	_accept(n) { if (!(this.whatToShow & (1 << (n.nodeType - 1)))) return 3; const f = this.filter; return !f ? 1 : typeof f === "function" ? f(n) : f.acceptNode(n); }
	nextNode() {
		let n = this.currentNode, r = 1;
		for (;;) {
			if (r !== 2 && n.firstChild) n = n.firstChild;
			else { while (n && n !== this.root && !n.nextSibling) n = n.parentNode; if (!n || n === this.root) return null; n = n.nextSibling; }
			r = this._accept(n);
			if (r === 1) return this.currentNode = n;
		}
	}
	previousNode() {
		let n = this.currentNode;
		while (n !== this.root) {
			let s = n.previousSibling;
			if (s) { while (s.lastChild) s = s.lastChild; n = s; } else { n = n.parentNode; if (!n || n === this.root) return null; }
			if (this._accept(n) === 1) return this.currentNode = n;
		}
		return null;
	}
	_side(from, next) { for (let n = from; n; n = n[next]) if (this._accept(n) === 1) return this.currentNode = n; return null; }
	firstChild() { return this._side(this.currentNode.firstChild, "nextSibling"); } lastChild() { return this._side(this.currentNode.lastChild, "previousSibling"); }
	nextSibling() { return this._side(this.currentNode.nextSibling, "nextSibling"); } previousSibling() { return this._side(this.currentNode.previousSibling, "previousSibling"); }
	parentNode() { for (let n = this.currentNode.parentNode; n && n !== this.root.parentNode; n = n.parentNode) if (this._accept(n) === 1) return this.currentNode = n; return null; }
}
class Range {
	constructor() { this.startContainer = this.endContainer = this.commonAncestorContainer = document; this.startOffset = this.endOffset = 0; this.collapsed = true; }
	setStart(n, o) { this.startContainer = this.commonAncestorContainer = n; this.startOffset = o; } setEnd(n, o) { this.endContainer = n; this.endOffset = o; this.collapsed = false; }
	setStartBefore(n) { this.setStart(n.parentNode, 0); } setStartAfter(n) { this.setStart(n.parentNode, 0); } setEndBefore(n) { this.setEnd(n.parentNode, 0); } setEndAfter(n) { this.setEnd(n.parentNode, 0); }
	selectNode(n) { this.setStart(n, 0); this.setEnd(n, 0); } selectNodeContents(n) { this.setStart(n, 0); this.setEnd(n, n.childNodes.length); } collapse() { this.collapsed = true; }
	createContextualFragment(html) { return parseFor(html); } getBoundingClientRect() { const n = this.startContainer; return n.getBoundingClientRect ? n.getBoundingClientRect() : new DOMRect(); } getClientRects() { return listOf([]); }
	deleteContents() {} extractContents() { return document.createDocumentFragment(); } cloneContents() { return document.createDocumentFragment(); } insertNode(n) { this.startContainer.appendChild(n); } cloneRange() { return Object.assign(new Range(), this); } detach() {} toString() { return ""; }
}
const selection = { anchorNode: null, focusNode: null, anchorOffset: 0, focusOffset: 0, isCollapsed: true, rangeCount: 0, type: "None", removeAllRanges() {}, addRange() {}, getRangeAt() { return new Range(); }, collapse() {}, empty() {}, selectAllChildren() {}, toString: () => "" };
const implementation = document.implementation;
if (implementation) define(Object.getPrototypeOf(implementation), { hasFeature: () => true, createHTMLDocument(title) { const root = document.createElement("html"), head = document.createElement("head"), body = document.createElement("body"); native.append.call(root, head); native.append.call(root, body); return define(root, { __proto__: null, documentElement: root, head, body, title: title || "", createElement: n => document.createElement(n), createTextNode: s => document.createTextNode(s), createDocumentFragment: () => document.createDocumentFragment(), implementation }); } });

/* ---------- MutationObserver and friends ---------- */

class MutationObserver {
	constructor(callback) { if (typeof callback !== "function") throw new TypeError("a function is needed"); this._callback = callback; this._targets = new Map(); this._records = []; }
	observe(target, o) { need(target, "observe"); o = { ...o }; if (o.attributes === undefined && (o.attributeFilter || o.attributeOldValue)) o.attributes = true; this._targets.set(target, o); observers.add(this); }
	disconnect() { this._targets.clear(); this._records = []; observers.delete(this); }
	takeRecords() { const r = this._records; this._records = []; return r; }
	_see(target, change) {
		for (const [t, o] of this._targets) {
			if (t !== target && !(o.subtree && t.contains(target))) continue;
			if (!o[change.type] || (change.type === "attributes" && o.attributeFilter && !o.attributeFilter.includes(change.attributeName))) continue;
			this._records.push({ attributeName: null, attributeNamespace: null, oldValue: null, addedNodes: [], removedNodes: [], previousSibling: null, nextSibling: null, ...change, target });
			if (!queued) { queued = true; later(() => { queued = false; for (const m of [...observers]) { const r = m.takeRecords(); if (r.length) guard(m._callback, m, r, m); } }); }
			return;
		}
	}
}
/* everything counts as visible: what waits to scroll into view is loaded at once */
class IntersectionObserver {
	constructor(callback, o = {}) { this._callback = callback; this._new = new Set(); this.root = o.root || null; this.rootMargin = o.rootMargin || "0px"; this.thresholds = [].concat(o.threshold || 0); }
	observe(e) { if (this._new.size === 0) setTimeout(() => { const list = [...this._new].map(target => { const r = target.getBoundingClientRect(); return { target, isIntersecting: true, intersectionRatio: 1, boundingClientRect: r, intersectionRect: r, rootBounds: null, time: performance.now() }; }); this._new.clear(); if (list.length) guard(this._callback, this, list, this); }, 30); this._new.add(e); }
	unobserve(e) { this._new.delete(e); } disconnect() { this._new.clear(); } takeRecords() { return []; }
}
class ResizeObserver {
	constructor(callback) { this._callback = callback; this._new = new Set(); }
	observe(e) { if (this._new.size === 0) setTimeout(() => { const list = [...this._new].map(target => { const r = boxOf(target), size = [{ inlineSize: r[4], blockSize: r[5] }]; return { target, contentRect: new DOMRect(0, 0, r[4], r[5]), contentBoxSize: size, borderBoxSize: [{ inlineSize: r[2], blockSize: r[3] }], devicePixelContentBoxSize: size }; }); this._new.clear(); if (list.length) guard(this._callback, this, list, this); }, 30); this._new.add(e); }
	unobserve(e) { this._new.delete(e); } disconnect() { this._new.clear(); }
}
class PerformanceObserver { constructor() {} observe() {} disconnect() {} takeRecords() { return []; } }
PerformanceObserver.supportedEntryTypes = [];

/* ---------- custom elements ---------- */

const upgraded = new WeakMap(), waiting = new Map(), building = [];
const walk = (n, f) => { if (n.nodeType === 1) f(n); for (let c = n.firstChild; c; c = c.nextSibling) if (c.nodeType === 1) walk(c, f); };
function upgrade(e, d) {
	if (upgraded.has(e)) return;
	upgraded.set(e, { watched: d.watched, connected: false });
	Object.setPrototypeOf(e, d.make.prototype);
	building.push(e);
	try { new d.make(); } catch (x) { report(x); } finally { const i = building.lastIndexOf(e); if (i >= 0) building.splice(i, 1); }
	if (e.attributeChangedCallback) for (const [name, value] of N.attributes(e)) if (d.watched.has(name)) guard(e.attributeChangedCallback, e, name, null, value, null);
}
function upgradeTree(n) {
	walk(n, e => {
		const d = registry.get(tagOf(e));
		if (!d) return;
		upgrade(e, d);
		const u = upgraded.get(e);
		if (!u.connected && inside(e)) { u.connected = true; if (e.connectedCallback) guard(e.connectedCallback, e); }
	});
}
const customElements = {
	define(name, make) {
		name = String(name);
		if (!/^[a-z][^A-Z\s]*-[^A-Z\s]*$/.test(name)) throw new DOMException("'" + name + "' is not a name for an element", "SyntaxError");
		if (registry.has(name)) throw new DOMException("'" + name + "' is defined already", "NotSupportedError");
		registry.set(name, { name, make, watched: new Set(make.observedAttributes || []) });
		if (state !== "loading" || document.body) for (const e of select(document, name, true)) upgradeTree(e);
		const w = waiting.get(name);
		if (w) { waiting.delete(name); w.done(make); }
	},
	get: name => { const d = registry.get(name); return d && d.make; }, getName: make => { for (const d of registry.values()) if (d.make === make) return d.name; return null; },
	whenDefined(name) { const d = registry.get(name); if (d) return Promise.resolve(d.make); let w = waiting.get(name); if (!w) { w = {}; w.promise = new Promise(r => { w.done = r; }); waiting.set(name, w); } return w.promise; },
	upgrade(root) { upgradeTree(root); }
};
/* class X extends HTMLElement { constructor() { super(); } } */
function constructorOf(name, proto) {
	const C = function () {
		if (!new.target || new.target === C) throw new TypeError("Illegal constructor");
		const e = building.pop();
		if (e) return e;
		for (const d of registry.values()) if (d.make === new.target) { const n = native.createElement.call(document, d.name); upgraded.set(n, { watched: d.watched, connected: false }); Object.setPrototypeOf(n, new.target.prototype); return n; }
		throw new TypeError("Illegal constructor");
	};
	Object.defineProperty(C, "name", { value: name, configurable: true });
	C.prototype = proto;
	define(proto, { __proto__: null, constructor: C });
	if (!Object.hasOwn(proto, Symbol.toStringTag)) Object.defineProperty(proto, Symbol.toStringTag, { value: name, configurable: true });
	return C;
}
for (const name in P) {
	if (name === "Window" || name === "EventTarget" || made.has(name)) continue;
	if (["URL", "URLSearchParams", "Console", "Location", "Navigator"].includes(name)) continue;
	Object.defineProperty(window, name, { value: constructorOf(name, P[name]), writable: true, configurable: true, enumerable: false });
}
define(P.HTMLSlotElement, { assignedNodes() { const root = this.closest("[data-shadow]"), host = root && root.host, name = attr(this, "name") || ""; return host ? Array.from(host.childNodes).filter(n => n !== root && (n.nodeType === 1 ? (attr(n, "slot") || "") === name : n.nodeType === 3 && !name)) : []; }, assignedElements() { return this.assignedNodes().filter(n => n.nodeType === 1); }, get name() { return attr(this, "name") || ""; } });
for (const n of ["HTMLMediaElement"]) if (!(n in window) || window[n].prototype !== P[n]) Object.defineProperty(window, n, { value: constructorOf(n, P[n]), writable: true, configurable: true, enumerable: false });
define(window, { __proto__: null, MediaSource, SourceBuffer, TimeRanges, MediaError });
for (const [i, n] of ["HAVE_NOTHING", "HAVE_METADATA", "HAVE_CURRENT_DATA", "HAVE_FUTURE_DATA", "HAVE_ENOUGH_DATA"].entries()) window.HTMLMediaElement[n] = i;
/* names that pages mention, mostly behind "instanceof" */
for (const name of ["SVGAnimatedString", "SVGAnimatedLength", "SVGLength", "Animation", "KeyframeEffect", "AnimationTimeline", "ClipboardItem", "MediaQueryList", "Selection", "StaticRange", "VisualViewport", "ElementInternals",
	"HTMLMediaElement", "PerformanceEntry", "PerformanceNavigationTiming", "CSSStyleDeclaration", "CSSRuleList", "StyleSheet", "StyleSheetList", "CSSStyleRule", "CSSMediaRule", "DOMStringMap", "DOMPoint", "DOMMatrix", "NodeIterator", "Storage", "Screen", "Crypto", "XMLDocument",
	"DataTransfer", "ServiceWorker", "Notification", "PictureInPictureWindow", "ProcessingInstruction", "Navigator", "Location", "History", "PermissionStatus", "FontFace", "HTMLPortalElement", "TrustedHTML", "NamedNodeMap", "DOMImplementation", "MutationRecord", "IntersectionObserverEntry", "ResizeObserverEntry", "DOMRectList", "ValidityState", "Touch", "TouchList", "WebKitCSSMatrix"])
	if (!(name in window)) Object.defineProperty(window, name, { value: constructorOf(name, Object.create(Object.prototype)), writable: true, configurable: true, enumerable: false });
for (const [name, parent, tag] of [["SVGGraphicsElement", "SVGElement"], ["SVGSVGElement", "SVGElement"], ["SVGPathElement", "SVGElement"], ["HTMLUnknownElement", "HTMLElement"]])
	if (!(name in window)) Object.defineProperty(window, name, { value: constructorOf(name, Object.create(P[parent])), writable: true, configurable: true, enumerable: false });
/* what this browser does not have must not look as if it had it */
for (const name of ["Worker", "SharedWorker", "Path2D", "ApplicationCache", "MediaController", "BroadcastChannel", "WebSocket", "EventSource"]) delete window[name];
/* these exist everywhere, so pages do not ask: a connection that never comes about */
class Line extends EventTarget {
	constructor(url) { super(); this.url = String(url); this.readyState = 0; this.onopen = this.onmessage = this.onerror = this.onclose = null; setTimeout(() => { this.readyState = this.constructor.CLOSED; fire(this, "error"); if (this.constructor === WebSocket) emit(this, Object.assign(new Event("close"), { code: 1006, reason: "", wasClean: false })); }, 50); }
	close() { this.readyState = this.constructor.CLOSED; }
}
class WebSocket extends Line { send() {} static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3; }
class EventSource extends Line { static CONNECTING = 0; static OPEN = 1; static CLOSED = 2; }
class BroadcastChannel extends EventTarget { constructor(name) { super(); this.name = String(name); this.onmessage = null; } postMessage() {} close() {} }
define(window, { __proto__: null, WebSocket, EventSource, BroadcastChannel });
for (const [name, make] of [["Text", s => document.createTextNode(s ?? "")], ["Comment", s => document.createComment(s ?? "")], ["DocumentFragment", () => document.createDocumentFragment()]]) {
	const C = function (s) { if (!new.target) throw new TypeError("Illegal constructor"); return make(s); };
	Object.defineProperty(C, "name", { value: name });
	C.prototype = P[name];
	define(P[name], { constructor: C });
	Object.defineProperty(window, name, { value: C, writable: true, configurable: true, enumerable: false });
}
Object.assign(window.Node, { ELEMENT_NODE: 1, TEXT_NODE: 3, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11, DOCUMENT_POSITION_DISCONNECTED: 1, DOCUMENT_POSITION_PRECEDING: 2, DOCUMENT_POSITION_FOLLOWING: 4, DOCUMENT_POSITION_CONTAINS: 8, DOCUMENT_POSITION_CONTAINED_BY: 16 });
define(window, { __proto__: null, ShadowRoot: class ShadowRoot {}, SVGElement: window.SVGElement || class SVGElement {}, HTMLDocument: window.Document, CDATASection: class CDATASection {},
	Image: function Image(w, h) { const e = document.createElement("img"); if (w !== undefined) e.width = w; if (h !== undefined) e.height = h; return e; },
	Audio: function Audio(src) { const e = document.createElement("audio"); if (src) e.src = src; return e; }, Option: function Option(t = "", v, d, s) { const e = document.createElement("option"); e.text = t; if (v !== undefined) e.value = v; if (s) e.selected = true; return e; } });

/* ---------- addresses ---------- */

const urlParts = /^([a-z][a-z0-9+.-]*:)(?:\/\/(?:([^:@\/?#]*)(?::([^@\/?#]*))?@)?(\[[^\]]*\]|[^:\/?#]*)(?::(\d*))?)?([^?#]*)(\?[^#]*)?(#.*)?$/i;
const standard = { "http:": "80", "https:": "443", "ws:": "80", "wss:": "443", "ftp:": "21" };
class URLSearchParams {
	#list = []; #changed;
	constructor(init = "", changed) {
		if (typeof changed === "function") this.#changed = changed;
		if (init === null || init === undefined) return;
		if (typeof init === "object") { for (const [k, v] of typeof init[Symbol.iterator] === "function" ? init : Object.entries(init)) this.#list.push([String(k), String(v)]); return; }
		const plain = s => { s = s.replace(/\+/g, " "); try { return decodeURIComponent(s); } catch (e) { return s; } };
		for (const p of String(init).replace(/^\?/, "").split("&")) if (p) { const i = p.indexOf("="); this.#list.push(i < 0 ? [plain(p), ""] : [plain(p.slice(0, i)), plain(p.slice(i + 1))]); }
	}
	#done() { if (this.#changed) this.#changed(this.toString()); }
	append(k, v) { this.#list.push([String(k), String(v)]); this.#done(); }
	delete(k, v) { this.#list = this.#list.filter(p => p[0] !== String(k) || (v !== undefined && p[1] !== String(v))); this.#done(); }
	get(k) { const p = this.#list.find(p => p[0] === String(k)); return p ? p[1] : null; } getAll(k) { return this.#list.filter(p => p[0] === String(k)).map(p => p[1]); }
	has(k, v) { return this.#list.some(p => p[0] === String(k) && (v === undefined || p[1] === String(v))); }
	set(k, v) { k = String(k); const i = this.#list.findIndex(p => p[0] === k); if (i < 0) this.#list.push([k, String(v)]); else { this.#list = this.#list.filter((p, n) => p[0] !== k || n === i); this.#list[i][1] = String(v); } this.#done(); }
	sort() { this.#list.sort((a, b) => a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0); this.#done(); }
	forEach(f, self) { for (const [k, v] of this.#list) f.call(self, v, k, this); }
	*entries() { for (const p of this.#list) yield [...p]; } *keys() { for (const p of this.#list) yield p[0]; } *values() { for (const p of this.#list) yield p[1]; } [Symbol.iterator]() { return this.entries(); }
	get size() { return this.#list.length; }
	toString() { const code = s => encodeURIComponent(s).replace(/%20/g, "+").replace(/[!'()~]/g, c => "%" + c.charCodeAt(0).toString(16).toUpperCase()); return this.#list.map(p => code(p[0]) + "=" + code(p[1])).join("&"); }
}
class URL {
	#p; #params;
	constructor(url, base) {
		url = String(url).trim();
		let full = base !== undefined ? N.join(String(base), url) : /^[a-z][a-z0-9+.-]*:/i.test(url) ? (/^(https?|ftp|file):/i.test(url) ? N.join(url, url) : url) : null;
		const m = full && urlParts.exec(full);
		if (!m || (/^https?:$/i.test(m[1]) && !m[4])) throw new TypeError("Invalid URL: " + url);
		const protocol = m[1].toLowerCase();
		this.#p = { protocol, username: m[2] || "", password: m[3] || "", hostname: (m[4] || "").toLowerCase(), port: m[5] && m[5] !== standard[protocol] ? m[5] : "", pathname: m[6] || (m[4] ? "/" : ""), search: m[7] && m[7] !== "?" ? m[7] : "", hash: m[8] && m[8] !== "#" ? m[8] : "" };
		if (standard[protocol] && !this.#p.pathname) this.#p.pathname = "/";
	}
	get searchParams() { return this.#params ||= new URLSearchParams(this.#p.search, s => { this.#p.search = s ? "?" + s : ""; }); }
	get href() { const p = this.#p; return p.protocol + (p.hostname || p.protocol === "file:" ? "//" + (p.username ? p.username + (p.password ? ":" + p.password : "") + "@" : "") + this.host : "") + p.pathname + p.search + p.hash; }
	set href(v) { this.#p = new URL(v).#p; this.#params = undefined; }
	get origin() { return /^(https?|ftp|wss?):$/.test(this.#p.protocol) ? this.#p.protocol + "//" + this.host : this.#p.protocol === "blob:" ? new URL(this.#p.pathname).origin : "null"; }
	get host() { return this.#p.hostname + (this.#p.port ? ":" + this.#p.port : ""); } set host(v) { const [h, port] = String(v).split(":"); this.#p.hostname = h; if (port !== undefined) this.port = port; }
	get protocol() { return this.#p.protocol; } set protocol(v) { this.#p.protocol = String(v).replace(/:.*$/, "").toLowerCase() + ":"; }
	get hostname() { return this.#p.hostname; } set hostname(v) { this.#p.hostname = String(v); }
	get port() { return this.#p.port; } set port(v) { v = String(v); this.#p.port = v === standard[this.#p.protocol] ? "" : v; }
	get pathname() { return this.#p.pathname; } set pathname(v) { v = String(v); this.#p.pathname = encodeURI(decode(v[0] === "/" ? v : "/" + v)).replace(/\?/g, "%3F").replace(/#/g, "%23"); }
	get search() { return this.#p.search; } set search(v) { v = String(v).replace(/^\?/, ""); this.#p.search = v ? "?" + v.replace(/#/g, "%23").replace(/ /g, "%20") : ""; this.#params = undefined; }
	get hash() { return this.#p.hash; } set hash(v) { v = String(v).replace(/^#/, ""); this.#p.hash = v ? "#" + v.replace(/ /g, "%20") : ""; }
	get username() { return this.#p.username; } set username(v) { this.#p.username = encodeURIComponent(v); } get password() { return this.#p.password; } set password(v) { this.#p.password = encodeURIComponent(v); }
	toString() { return this.href; } toJSON() { return this.href; }
	static canParse(url, base) { try { new URL(url, base); return true; } catch (e) { return false; } } static parse(url, base) { try { return new URL(url, base); } catch (e) { return null; } }
	static createObjectURL(blob) { const url = "blob:" + location.origin + "/" + crypto.randomUUID(); blobs.set(url, blob); return url; } static revokeObjectURL(url) { blobs.delete(String(url)); }
}
const decode = s => { try { return decodeURI(s); } catch (e) { return s; } };

/* the address of the page: pushState() changes it without loading anything */
let here = N.url();
const entries = [{ url: here, state: null }];
let place = 0;
const go = (url, replace) => {
	const next = N.join(document.baseURI, String(url));
	if (!next) throw new DOMException("'" + url + "' is not an address", "SyntaxError");
	if (next.includes("#") && next.split("#")[0] === here.split("#")[0]) {
		const old = here;
		if (next === old) return;
		here = next;
		if (replace) entries[place] = { url: here, state: null }; else { entries.length = ++place; entries.push({ url: here, state: null }); }
		toHash();
		setTimeout(() => { fire(window, "popstate", PopStateEvent, { state: null }); fire(window, "hashchange", HashChangeEvent, { oldURL: old, newURL: here }); }, 0);
		return;
	}
	if (/^javascript:/i.test(next)) return;
	N.go(next, !!replace);
};
const toHash = () => { const id = decode(here.split("#")[1] || ""); const e = id && document.getElementById(id); if (e) e.scrollIntoView(); };
const location = {
	get href() { return here; }, set href(v) { go(v); }, assign(v) { go(v); }, replace(v) { go(v, true); }, reload() { N.reload(); }, toString() { return here; }, get ancestorOrigins() { return listOf([]); }
};
for (const k of ["protocol", "host", "hostname", "port", "pathname", "search", "hash", "origin"])
	Object.defineProperty(location, k, { enumerable: true, get() { try { return new URL(here)[k]; } catch (e) { return ""; } }, set(v) { const u = new URL(here); u[k] = v; go(u.href); } });
for (const target of [window, document]) Object.defineProperty(target, "location", { get: () => location, set: v => go(v), configurable: false, enumerable: true });
const turn = by => { const next = entries[place + by]; if (!next) { N.history(by); return; } place += by; const old = here; here = next.url; setTimeout(() => { fire(window, "popstate", PopStateEvent, { state: next.state }); if (old.split("#")[0] === here.split("#")[0] && old !== here) fire(window, "hashchange", HashChangeEvent, { oldURL: old, newURL: here }); }, 0); };
const newState = (state, url, replace) => {
	if (url !== undefined && url !== null) { const next = N.join(document.baseURI, String(url)); if (!next || new URL(next).origin !== location.origin) throw new DOMException("the address belongs to another site", "SecurityError"); if (!N.shown(next)) return; here = next; }
	const e = { url: here, state: structuredClone(state) };
	if (replace) entries[place] = e; else { entries.length = ++place; entries.push(e); }
};
const history = { get length() { return entries.length; }, get state() { return entries[place].state; }, scrollRestoration: "auto", pushState(s, t, url) { newState(s, url, false); }, replaceState(s, t, url) { newState(s, url, true); }, back() { turn(-1); }, forward() { turn(1); }, go(n = 0) { if (n === 0) N.reload(); else turn(n); } };

/* ---------- text, data, random ---------- */

class TextEncoder { get encoding() { return "utf-8"; } encode(s = "") { return new Uint8Array(N.encode(String(s))); } encodeInto(s, into) { const b = this.encode(s), n = Math.min(b.length, into.length); into.set(b.subarray(0, n)); return { read: s.length, written: n }; } }
const bytes = v => v instanceof ArrayBuffer ? new Uint8Array(v) : ArrayBuffer.isView(v) ? new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : new Uint8Array(0);
class TextDecoder {
	#rest = new Uint8Array(0);
	constructor(encoding = "utf-8", o = {}) { this.encoding = String(encoding).toLowerCase(); this.fatal = !!o.fatal; this.ignoreBOM = !!o.ignoreBOM; }
	decode(v, o = {}) {
		let b = v === undefined ? new Uint8Array(0) : bytes(v);
		if (/^(utf-16|utf-16le)$/.test(this.encoding)) { let s = ""; for (let i = 0; i + 1 < b.length; i += 2) s += String.fromCharCode(b[i] | b[i + 1] << 8); return s; }
		if (!/^utf-?8$/.test(this.encoding)) { let s = ""; for (const c of b) s += String.fromCharCode(c); return s; }
		if (this.#rest.length) { const all = new Uint8Array(this.#rest.length + b.length); all.set(this.#rest); all.set(b, this.#rest.length); b = all; this.#rest = new Uint8Array(0); }
		if (o.stream) { let n = b.length, k = 0; while (k < 3 && n - k > 0 && (b[n - 1 - k] & 0xC0) === 0x80) k++; const lead = b[n - 1 - k]; if (lead >= 0xC0 && k + 1 < (lead >= 0xF0 ? 4 : lead >= 0xE0 ? 3 : 2)) { this.#rest = b.slice(n - 1 - k); b = b.subarray(0, n - 1 - k); } }
		const s = N.decode(b.buffer, b.byteOffset, b.byteLength);
		return !this.ignoreBOM && s.charCodeAt(0) === 0xFEFF ? s.slice(1) : s;
	}
}
const crypto = { getRandomValues(a) { const b = bytes(a); if (b.length > 65536) throw new DOMException("too many bytes", "QuotaExceededError"); b.set(new Uint8Array(N.random(b.length))); return a; },
	randomUUID() { const b = crypto.getRandomValues(new Uint8Array(16)); b[6] = b[6] & 15 | 64; b[8] = b[8] & 63 | 128; const h = [...b].map(x => x.toString(16).padStart(2, "0")).join(""); return h.slice(0, 8) + "-" + h.slice(8, 12) + "-" + h.slice(12, 16) + "-" + h.slice(16, 20) + "-" + h.slice(20); }, subtle: undefined };
const started = N.now();
const marks = [];
const performance = { now: () => N.now() - started, timeOrigin: Date.now(), mark(name) { const m = { name, entryType: "mark", startTime: performance.now(), duration: 0 }; marks.push(m); return m; }, measure(name) { return { name, entryType: "measure", startTime: 0, duration: 0 }; }, clearMarks() { marks.length = 0; }, clearMeasures() {}, clearResourceTimings() {}, setResourceTimingBufferSize() {},
	getEntries: () => [], getEntriesByName: n => marks.filter(m => m.name === n), getEntriesByType: () => [], timing: { navigationStart: Date.now(), domLoading: Date.now(), responseStart: Date.now(), fetchStart: Date.now(), domInteractive: 0, domContentLoadedEventEnd: 0, loadEventEnd: 0 }, navigation: { type: 0, redirectCount: 0 }, toJSON() { return {}; }, addEventListener() {}, removeEventListener() {} };
function structuredClone(value) {
	const seen = new Map();
	const copy = v => {
		if (typeof v === "function" || typeof v === "symbol") throw new DOMException("this cannot be cloned", "DataCloneError");
		if (typeof v !== "object" || v === null) return v;
		if (seen.has(v)) return seen.get(v);
		let r;
		if (v instanceof Date) r = new Date(v); else if (v instanceof RegExp) r = new RegExp(v.source, v.flags); else if (v instanceof ArrayBuffer) r = v.slice(0); else if (ArrayBuffer.isView(v)) r = new v.constructor(v); else if (v instanceof Blob) return v;
		if (r) { seen.set(v, r); return r; }
		if (v instanceof Map) { seen.set(v, r = new Map()); for (const [k, x] of v) r.set(copy(k), copy(x)); return r; }
		if (v instanceof Set) { seen.set(v, r = new Set()); for (const x of v) r.add(copy(x)); return r; }
		if (v instanceof Error) { r = new v.constructor(v.message); seen.set(v, r); return r; }
		if (isNode(v)) throw new DOMException("nodes cannot be cloned", "DataCloneError");
		seen.set(v, r = Array.isArray(v) ? [] : {});
		for (const k of Object.keys(v)) r[k] = copy(v[k]);
		return r;
	};
	return copy(value);
}
const joinBytes = parts => { const list = parts.map(p => p instanceof Blob ? p._bytes : typeof p === "string" ? new TextEncoder().encode(p) : p instanceof ArrayBuffer || ArrayBuffer.isView(p) ? bytes(p) : new TextEncoder().encode(String(p))); const all = new Uint8Array(list.reduce((n, b) => n + b.length, 0)); let at = 0; for (const b of list) all.set(b, at), at += b.length; return all; };
class Blob {
	constructor(parts = [], o = {}) { define(this, { __proto__: null, _bytes: joinBytes(Array.from(parts)), type: String(o.type || "").toLowerCase() }); }
	get size() { return this._bytes.length; } slice(a, b, type) { return new Blob([this._bytes.slice(a, b)], { type }); }
	arrayBuffer() { return Promise.resolve(this._bytes.slice().buffer); } bytes() { return Promise.resolve(this._bytes.slice()); } text() { return Promise.resolve(new TextDecoder().decode(this._bytes)); } stream() { return streamOf(this._bytes); }
}
class File extends Blob { constructor(parts, name, o = {}) { super(parts, o); define(this, { __proto__: null, name: String(name), lastModified: o.lastModified ?? Date.now() }); } }
const base64 = b => { let s = ""; for (let i = 0; i < b.length; i += 8192) s += String.fromCharCode(...b.subarray(i, i + 8192)); return btoa(s); };
class FileReader extends EventTarget {
	constructor() { super(); this.readyState = 0; this.result = this.error = null; }
	#read(blob, make) { this.readyState = 1; setTimeout(() => { this.result = make(blob._bytes); this.readyState = 2; fire(this, "load", ProgressEvent); fire(this, "loadend", ProgressEvent); }, 0); }
	readAsText(b) { this.#read(b, x => new TextDecoder().decode(x)); } readAsArrayBuffer(b) { this.#read(b, x => x.slice().buffer); } readAsDataURL(b) { this.#read(b, x => "data:" + (b.type || "application/octet-stream") + ";base64," + base64(x)); } readAsBinaryString(b) { this.#read(b, x => [...x].map(c => String.fromCharCode(c)).join("")); } abort() {}
}
class FormData {
	#list = [];
	constructor(form, button) {
		if (form) for (const e of form.elements) {
			const name = attr(e, "name"), type = e.type || "";
			if (!name || e.disabled || (/^(checkbox|radio)$/.test(type) && !e.checked) || (/^(submit|button|image|reset)$/.test(type) && e !== button) || /^(fieldset|object|output)$/.test(tagOf(e))) continue;
			if (tagOf(e) === "select") for (const o of e.selectedOptions) this.append(name, o.value); else if (type === "file") this.append(name, new File([], "")); else this.append(name, /^(checkbox|radio)$/.test(type) && attr(e, "value") === null ? "on" : e.value);
		}
	}
	append(k, v, file) { this.#list.push([String(k), v instanceof Blob ? (v instanceof File && file === undefined ? v : new File([v], file ?? "blob", { type: v.type })) : String(v)]); }
	delete(k) { this.#list = this.#list.filter(p => p[0] !== k); } get(k) { const p = this.#list.find(p => p[0] === k); return p ? p[1] : null; } getAll(k) { return this.#list.filter(p => p[0] === k).map(p => p[1]); } has(k) { return this.#list.some(p => p[0] === k); } set(k, v, f) { this.delete(k); this.append(k, v, f); }
	forEach(f, self) { for (const [k, v] of this.#list) f.call(self, v, k, this); } *entries() { yield* this.#list; } *keys() { for (const p of this.#list) yield p[0]; } *values() { for (const p of this.#list) yield p[1]; } [Symbol.iterator]() { return this.entries(); }
}

/* ---------- loading ---------- */

class AbortSignal extends EventTarget {
	constructor() { super(); this.aborted = false; this.reason = undefined; this.onabort = null; }
	throwIfAborted() { if (this.aborted) throw this.reason; }
	_stop(reason) { if (this.aborted) return; this.aborted = true; this.reason = reason === undefined ? new DOMException("the operation was aborted", "AbortError") : reason; fire(this, "abort"); }
	static abort(reason) { const s = new AbortSignal(); s._stop(reason); return s; } static timeout(ms) { const s = new AbortSignal(); setTimeout(() => s._stop(new DOMException("it took too long", "TimeoutError")), ms); return s; }
	static any(list) { const s = new AbortSignal(); for (const x of list) { if (x.aborted) { s._stop(x.reason); break; } x.addEventListener("abort", () => s._stop(x.reason)); } return s; }
}
class AbortController { constructor() { this.signal = new AbortSignal(); } abort(reason) { this.signal._stop(reason); } }
class Headers {
	#map = new Map();
	constructor(init) { if (init) for (const [k, v] of typeof init[Symbol.iterator] === "function" ? init : Object.entries(init)) this.append(k, v); }
	#key(k) { k = String(k).toLowerCase(); if (!/^[!#$%&'*+.^_`|~0-9a-z-]+$/.test(k)) throw new TypeError("'" + k + "' is not a header name"); return k; }
	append(k, v) { k = this.#key(k); v = String(v).trim(); if (/[\r\n\0]/.test(v)) throw new TypeError("bad header value"); this.#map.set(k, this.#map.has(k) ? this.#map.get(k) + ", " + v : v); }
	set(k, v) { this.#map.delete(this.#key(k)); this.append(k, v); } get(k) { return this.#map.get(this.#key(k)) ?? null; } has(k) { return this.#map.has(this.#key(k)); } delete(k) { this.#map.delete(this.#key(k)); } getSetCookie() { return []; }
	forEach(f, self) { for (const [k, v] of this) f.call(self, v, k, this); } *entries() { for (const k of [...this.#map.keys()].sort()) yield [k, this.#map.get(k)]; } *keys() { for (const p of this) yield p[0]; } *values() { for (const p of this) yield p[1]; } [Symbol.iterator]() { return this.entries(); }
}
const streamOf = b => ({ locked: false, getReader() { this.locked = true; let done = b.length === 0; return { read() { if (done) return Promise.resolve({ done: true, value: undefined }); done = true; return Promise.resolve({ done: false, value: b }); }, releaseLock() {}, cancel: () => Promise.resolve(), closed: Promise.resolve() }; }, cancel: () => Promise.resolve(), async *[Symbol.asyncIterator]() { if (b.length) yield b; }, pipeThrough(t) { return t.readable || this; }, tee() { return [streamOf(b), streamOf(b)]; } });
/* a body in any of the shapes pages use -> [bytes or string, its type] */
function bodyOf(v) {
	if (v === null || v === undefined) return [null, null];
	if (typeof v === "string") return [new TextEncoder().encode(v), "text/plain;charset=UTF-8"];
	if (v instanceof URLSearchParams) return [new TextEncoder().encode(v.toString()), "application/x-www-form-urlencoded;charset=UTF-8"];
	if (v instanceof Blob) return [v._bytes, v.type || null];
	if (v instanceof FormData) {
		const mark = "----MyRustOS" + crypto.randomUUID().replace(/-/g, ""), out = [], q = s => String(s).replace(/"/g, "%22").replace(/[\r\n]+/g, " ");
		for (const [k, x] of v) out.push("--" + mark + "\r\nContent-Disposition: form-data; name=\"" + q(k) + "\"", ...(x instanceof Blob ? ["; filename=\"" + q(x.name) + "\"\r\nContent-Type: " + (x.type || "application/octet-stream") + "\r\n\r\n", x] : ["\r\n\r\n" + x]), "\r\n");
		return [joinBytes([...out, "--" + mark + "--\r\n"]), "multipart/form-data; boundary=" + mark];
	}
	if (v instanceof ArrayBuffer || ArrayBuffer.isView(v)) return [bytes(v).slice(), null];
	return [new TextEncoder().encode(String(v)), "text/plain;charset=UTF-8"];
}
class Body {
	_start(b) { define(this, { __proto__: null, _data: b, bodyUsed: false }); }
	#take() { if (this.bodyUsed) return Promise.reject(new TypeError("the body was read already")); define(this, { __proto__: null, bodyUsed: this._data !== null }); return Promise.resolve(this._data || new Uint8Array(0)); }
	arrayBuffer() { return this.#take().then(b => b.slice().buffer); } bytes() { return this.#take().then(b => b.slice()); } text() { return this.#take().then(b => new TextDecoder().decode(b)); } json() { return this.text().then(JSON.parse); } blob() { return this.#take().then(b => new Blob([b], { type: this.headers.get("content-type") || "" })); }
	formData() { return this.text().then(t => { const f = new FormData(); for (const [k, v] of new URLSearchParams(t)) f.append(k, v); return f; }); }
	get body() { return this._data === null ? null : streamOf(this._data); }
}
class Request extends Body {
	constructor(input, o = {}) {
		super();
		const from = input instanceof Request ? input : null, method = String(o.method || (from && from.method) || "GET");
		if (!/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(method) || /^(connect|trace|track)$/i.test(method)) throw new TypeError("'" + method + "' is not a method");
		Object.assign(this, { url: from ? from.url : new URL(String(input), document.baseURI).href, method: /^(get|post|put|delete|head|options)$/i.test(method) ? method.toUpperCase() : method, headers: new Headers(o.headers || (from && from.headers)), credentials: o.credentials || (from && from.credentials) || "same-origin", mode: o.mode || (from && from.mode) || "cors", redirect: o.redirect || "follow", cache: o.cache || "default", signal: o.signal || (from && from.signal) || null, referrer: "about:client", integrity: "", keepalive: false });
		let [b, type] = o.body !== undefined ? bodyOf(o.body) : from ? [from._data, null] : [null, null];
		if (b !== null && /^(GET|HEAD)$/.test(this.method)) throw new TypeError("a " + this.method + " request has no body");
		if (type && !this.headers.has("content-type")) this.headers.set("content-type", type);
		this._start(b);
	}
	clone() { return new Request(this); }
}
class Response extends Body {
	constructor(b = null, o = {}) { super(); const [data, type] = bodyOf(b); Object.assign(this, { status: o.status ?? 200, statusText: o.statusText || "", headers: new Headers(o.headers), url: "", redirected: false, type: "default" }); if (type && !this.headers.has("content-type")) this.headers.set("content-type", type); this._start(data); }
	get ok() { return this.status >= 200 && this.status < 300; }
	clone() { const r = new Response(null, this); r._start(this._data); return Object.assign(r, { url: this.url, redirected: this.redirected, type: this.type }); }
	static error() { return Object.assign(new Response(null, { status: 200 }), { status: 0, type: "error" }); } static json(v, o = {}) { const h = new Headers(o.headers); if (!h.has("content-type")) h.set("content-type", "application/json"); return new Response(JSON.stringify(v), { ...o, headers: h }); } static redirect(url, status = 302) { return new Response(null, { status, headers: { location: url } }); }
}
/* what only the browser may say */
const forbidden = /^(accept-(charset|encoding)|access-control-request-.*|connection|content-length|cookie2?|date|dnt|expect|host|keep-alive|origin|permissions-policy|referer|set-cookie|te|trailer|transfer-encoding|upgrade|via|proxy-.*|sec-.*)$/;
const simple = (k, v) => /^(accept|accept-language|content-language)$/.test(k) || (k === "content-type" && /^(application\/x-www-form-urlencoded|multipart\/form-data|text\/plain)(;|$)/i.test(v));
/* one request. Whether the page may read the answer is decided in script_myos.c, where no script can change it */
function load(req, done) { /* done(error, {status, statusText, headers, url, body, opaque}) */
	const id = N.fetch(req.method, req.url.split("#")[0], [...req.headers].map(([k, v]) => k + ": " + v + "\r\n").join(""), req._data === null ? null : req._data.slice().buffer,
		req.credentials === "include" ? 2 : req.credentials === "omit" ? 0 : 1, req.mode, (status, statusText, head, url, body) => {
			if (status === 0) return done(new TypeError("Failed to fetch: " + statusText));
			if (status < 0) return done(null, { status: 0, statusText: "", headers: new Headers(), url: "", body: new Uint8Array(0), opaque: true });
			const headers = new Headers();
			for (const line of head.split("\r\n")) { const i = line.indexOf(":"); if (i > 0) try { headers.append(line.slice(0, i), line.slice(i + 1)); } catch (e) {} }
			done(null, { status, statusText, headers, url, body: new Uint8Array(body), opaque: false });
		});
	if (id < 0) later(() => done(new TypeError("Failed to fetch")));
	return () => { if (id > 0) N.abort(id); };
}
const local = url => { if (/^blob:/i.test(url)) { const b = blobs.get(url); return b ? { type: b.type, body: b._bytes } : null; } const m = /^data:([^,]*?)(;base64)?,([\s\S]*)$/i.exec(url); if (!m) return undefined; const text = (() => { try { return decodeURIComponent(m[3]); } catch (e) { return m[3]; } })(); return { type: m[1] || "text/plain", body: m[2] ? Uint8Array.from(atob(text), c => c.charCodeAt(0)) : new TextEncoder().encode(text) }; };
function fetch(input, o) {
	return new Promise((yes, no) => {
		const req = new Request(input, o);
		if (req.signal && req.signal.aborted) return no(req.signal.reason);
		const mine = local(req.url);
		if (mine === null) return no(new TypeError("Failed to fetch"));
		if (mine) return yes(Object.assign(new Response(mine.body, { headers: { "content-type": mine.type } }), { url: req.url }));
		if (!/^https?:/i.test(req.url)) return no(new TypeError("Failed to fetch"));
		const stop = load(req, (error, r) => {
			if (error) return no(error);
			const a = new Response(null, { status: r.status, statusText: r.statusText, headers: r.headers });
			a._start(r.opaque ? null : r.body);
			yes(Object.assign(a, { url: r.url, redirected: !r.opaque && r.url !== req.url.split("#")[0], type: r.opaque ? "opaque" : "basic" }));
		});
		if (req.signal) req.signal.addEventListener("abort", () => { stop(); no(req.signal.reason); });
	});
}
class XMLHttpRequest extends EventTarget {
	#req; #stop; #headers; #out; #timer; #mime;
	constructor() { super(); Object.assign(this, { readyState: 0, status: 0, statusText: "", responseType: "", responseURL: "", timeout: 0, withCredentials: false, upload: new EventTarget(), onreadystatechange: null, onload: null, onerror: null, onloadend: null, onprogress: null, onabort: null, ontimeout: null, onloadstart: null }); }
	#to(n) { this.readyState = n; fire(this, "readystatechange"); }
	open(method, url, wait = true) { this.abort(); if (wait === false) console.warn("a synchronous request is answered later here"); this.#req = { method, url }; this.#out = new Headers(); this.#headers = new Headers(); this.status = 0; this._data = null; this.#to(1); }
	setRequestHeader(k, v) { if (this.readyState !== 1) throw new DOMException("open() first", "InvalidStateError"); this.#out.append(k, v); }
	overrideMimeType(m) { this.#mime = m; }
	send(b) {
		if (this.readyState !== 1) throw new DOMException("open() first", "InvalidStateError");
		const get = /^(get|head)$/i.test(this.#req.method), req = new Request(this.#req.url, { method: this.#req.method, headers: this.#out, body: get ? undefined : b, credentials: this.withCredentials ? "include" : "same-origin" });
		const end = (type, error) => { clearTimeout(this.#timer); this.#stop = null; if (error) { this.status = 0; this._data = null; } this.#to(4); const n = this._data ? this._data.length : 0; fire(this, type, ProgressEvent, { loaded: n, total: n, lengthComputable: true }); fire(this, "loadend", ProgressEvent, { loaded: n, total: n, lengthComputable: true }); };
		fire(this, "loadstart", ProgressEvent);
		const finish = r => { this.status = r.status; this.statusText = r.statusText; this.responseURL = r.url; this.#headers = r.headers; this.#to(2); this._data = r.body; this.#to(3); fire(this, "progress", ProgressEvent, { loaded: r.body.length, total: r.body.length, lengthComputable: true }); end("load"); };
		const mine = local(req.url);
		if (mine !== undefined) { setTimeout(() => mine ? finish({ status: 200, statusText: "OK", url: req.url, headers: new Headers({ "content-type": mine.type }), body: mine.body }) : end("error", true), 0); return; }
		this.#stop = load(req, (error, r) => error ? end("error", true) : finish(r));
		if (this.timeout > 0) this.#timer = setTimeout(() => { if (this.#stop) { this.#stop(); end("timeout", true); } }, this.timeout);
	}
	abort() { if (this.#stop) { this.#stop(); this.#stop = null; clearTimeout(this.#timer); this.readyState = 4; fire(this, "abort", ProgressEvent); fire(this, "loadend", ProgressEvent); this.readyState = 0; } }
	getResponseHeader(k) { return this.#headers ? this.#headers.get(k) : null; } getAllResponseHeaders() { return this.#headers ? [...this.#headers].map(([k, v]) => k + ": " + v + "\r\n").join("") : ""; }
	get responseText() { return this._data ? new TextDecoder().decode(this._data) : ""; }
	get response() { if (this.responseType === "" || this.responseType === "text") return this.responseText; if (this.readyState !== 4 || !this._data) return null; switch (this.responseType) { case "json": try { return JSON.parse(this.responseText); } catch (e) { return null; } case "arraybuffer": return this._data.slice().buffer; case "blob": return new Blob([this._data], { type: this.#mime || this.getResponseHeader("content-type") || "" }); case "document": return this.responseXML; } return null; }
	get responseXML() { return this._data ? new DOMParser().parseFromString(this.responseText, "text/html") : null; }
}
[0, 1, 2, 3, 4].forEach((n, i) => { const k = ["UNSENT", "OPENED", "HEADERS_RECEIVED", "LOADING", "DONE"][i]; XMLHttpRequest[k] = XMLHttpRequest.prototype[k] = n; });
class DOMParser { parseFromString(s, type) { const d = document.implementation.createHTMLDocument(""); if (/html/.test(type || "")) { d.body.innerHTML = String(s).replace(/<!doctype[^>]*>/i, "").replace(/<\/?(html|head|body)\b[^>]*>/gi, ""); for (const e of Array.from(d.body.querySelectorAll("title,meta,link"))) if (e.parentNode === d.body) native.append.call(d.head, e); } else d.body.innerHTML = s; return d; } }
class XMLSerializer { serializeToString(n) { return serialize(n); } }

/* ---------- storage: one small file per site ---------- */

function storage(kept) {
	let map = null, timer = 0;
	const open = () => { if (map) return map; map = new Map(); if (kept) { const s = N.read(); if (s) try { map = new Map(Object.entries(JSON.parse(s))); } catch (e) {} } return map; };
	const write = () => { N.write(JSON.stringify(Object.fromEntries(open()))); timer = 0; };
	const save = () => { if (kept && !timer) timer = setTimeout(write, 300); };
	const api = {
		get length() { return open().size; }, key: i => [...open().keys()][i] ?? null, getItem: k => open().get(String(k)) ?? null,
		setItem(k, v) { k = String(k), v = String(v); let size = k.length + v.length; for (const [a, b] of open()) if (a !== k) size += a.length + b.length; if (size > 2500000) throw new DOMException("the storage of this site is full", "QuotaExceededError"); open().set(k, v); save(); },
		removeItem(k) { if (open().delete(String(k))) save(); }, clear() { open().clear(); save(); }
	};
	if (kept) leaving.push(() => { if (timer) write(); });
	return new Proxy(api, { get: (t, k) => typeof k !== "string" || k in t ? t[k] : open().get(k), set: (t, k, v) => (t.setItem(k, v), true), has: (t, k) => k in t || open().has(k), deleteProperty: (t, k) => (t.removeItem(k), true), ownKeys: () => [...open().keys()], getOwnPropertyDescriptor: (t, k) => open().has(k) ? { value: open().get(k), writable: true, enumerable: true, configurable: true } : undefined, defineProperty: (t, k, d) => (t.setItem(k, d.value), true) });
}
const leaving = [];

/* ---------- the window ---------- */

const styles = e => new Proxy({}, { get(t, k) {
	if (k === "getPropertyValue") return name => {
		name = String(name);
		if (!name.startsWith("--")) return N.style(e, name) || "";
		for (let n = e; n && n.nodeType === 1; n = n.parentNode) if ((attr(n, "style") || "").includes(name)) { const v = n.style.getPropertyValue(name); if (v) return v; }
		return N.variable(e, name); /* rules for <html> and <body>; other elements cannot have their own yet */
	};
	if (typeof k !== "string") return undefined;
	if (k === "length") return 0;
	if (k === "getPropertyPriority") return () => "";
	return N.style(e, k === "cssFloat" ? "float" : kebab(k)) ?? "";
}, has: () => true });
const media = q => { const l = new EventTarget(); return define(l, { __proto__: null, media: String(q), get matches() { return N.media(String(q)); }, onchange: null, addListener(f) { listen(l, "change", f); }, removeListener(f) { unlisten(l, "change", f); } }); };
let frame = 0;
const frames = new Map();
const queueMicrotask = f => { if (typeof f !== "function") throw new TypeError("a function is needed"); later(f); };
const call = f => typeof f === "function" ? f : () => (0, eval)(String(f)); /* setTimeout("code", 5) */
const navigator = window.navigator;
define(Object.getPrototypeOf(navigator), { language: "en-US", languages: Object.freeze(["en-US", "en", "th"]), onLine: true, hardwareConcurrency: 4, deviceMemory: 4, maxTouchPoints: 0, webdriver: false, doNotTrack: null, vendor: "", platform: "Linux x86_64", plugins: listOf([]), mimeTypes: listOf([]), pdfViewerEnabled: false,
	userActivation: { hasBeenActive: true, isActive: true }, sendBeacon(url, b) { fetch(url, { method: "POST", body: b, mode: "no-cors", credentials: "include" }).catch(() => {}); return true; }, vibrate: () => false, javaEnabled: () => false,
	clipboard: { writeText(s) { return N.copy(String(s)) ? Promise.resolve() : Promise.reject(new DOMException("not now", "NotAllowedError")); }, readText: () => Promise.reject(new DOMException("pages may not read the clipboard", "NotAllowedError")) },
	permissions: { query: d => Promise.resolve(define(new EventTarget(), { __proto__: null, state: "denied", name: d && d.name, onchange: null })) }, connection: undefined, storage: { estimate: () => Promise.resolve({ usage: 0, quota: 2500000 }), persist: () => Promise.resolve(false), persisted: () => Promise.resolve(false) } });
const screen = { get width() { return N.viewport()[0]; }, get height() { return N.viewport()[1]; }, get availWidth() { return N.viewport()[0]; }, get availHeight() { return N.viewport()[1]; }, colorDepth: 24, pixelDepth: 24, availLeft: 0, availTop: 0, orientation: { type: "landscape-primary", angle: 0, addEventListener() {}, removeEventListener() {} } };
class MessagePort extends EventTarget { constructor() { super(); this.onmessage = null; } postMessage(data) { const to = this._other; data = structuredClone(data); setTimeout(() => to && fire(to, "message", MessageEvent, { data }), 0); } start() {} close() {} }
class MessageChannel { constructor() { this.port1 = new MessagePort(); this.port2 = new MessagePort(); define(this.port1, { __proto__: null, _other: this.port2 }); define(this.port2, { __proto__: null, _other: this.port1 }); } }
define(window, { __proto__: null, performance, crypto, history, screen, customElements, structuredClone, queueMicrotask, fetch, localStorage: storage(true), sessionStorage: storage(false) });
define(window, { __proto__: null, URL, URLSearchParams, TextEncoder, TextDecoder, Blob, File, FileReader, FormData, AbortController, AbortSignal, Headers, Request, Response, XMLHttpRequest, DOMParser, XMLSerializer, MutationObserver, IntersectionObserver, ResizeObserver, PerformanceObserver, DOMRect, DOMRectReadOnly, TreeWalker, Range, MessageChannel, MessagePort });
define(window, { __proto__: null, WebKitMutationObserver: MutationObserver, NodeFilter: { SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_TEXT: 4, SHOW_COMMENT: 128, FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3 },
	CSS: { escape: s => String(s).replace(/[\0-\x1f\x7f]|^[0-9]|^-(?=[0-9]|$)|[^\w\u0080-\uffff-]/g, c => c === "\0" ? "\uFFFD" : /[\0-\x1f\x7f0-9]/.test(c) ? "\\" + c.charCodeAt(0).toString(16) + " " : "\\" + c), supports: (a, b) => N.supports(b === undefined ? String(a) : "(" + a + ":" + b + ")") },
	getComputedStyle: e => styles(e), matchMedia: media, getSelection: () => selection,
	requestAnimationFrame(f) { const id = ++frame; frames.set(id, setTimeout(() => { frames.delete(id); f(performance.now()); }, 16)); return id; }, cancelAnimationFrame(id) { if (frames.has(id)) { clearTimeout(frames.get(id)); frames.delete(id); } },
	requestIdleCallback(f) { return setTimeout(() => f({ didTimeout: false, timeRemaining: () => 40 }), 1); }, cancelIdleCallback(id) { clearTimeout(id); }, setImmediate: undefined,
	setTimeout(f, ms, ...args) { return setTimeout(call(f), Math.max(0, +ms || 0), ...args); }, setInterval(f, ms, ...args) { return setInterval(call(f), Math.max(0, +ms || 0), ...args); }, clearTimeout, clearInterval,
	scrollTo(x, y) { if (typeof x === "object" && x) N.scroll(x.left ?? N.scrolled()[0], x.top ?? N.scrolled()[1]); else N.scroll(+x || 0, +y || 0); }, scrollBy(x, y) { const [a, b] = N.scrolled(); if (typeof x === "object" && x) N.scroll(a + (x.left || 0), b + (x.top || 0)); else N.scroll(a + (+x || 0), b + (+y || 0)); },
	open(url) { if (url) go(url); return null; }, close() {}, print() {}, focus() {}, blur() {}, stop() {}, moveTo() {}, resizeTo() {}, confirm: () => false, prompt: () => null,
	postMessage(data, to) { data = structuredClone(data); setTimeout(() => fire(window, "message", MessageEvent, { data, origin: location.origin, source: window }), 0); }, reportError(e) { report(e); },
	isSecureContext: location.protocol === "https:" || /^(localhost|127\.0\.0\.1|\[::1\])$/.test(location.hostname), origin: location.origin, crossOriginIsolated: false, devicePixelRatio: 1, closed: false, opener: null, length: 0, status: "", name: "", frameElement: null, screenX: 0, screenY: 0, screenLeft: 0, screenTop: 0, external: {}, clientInformation: navigator,
	get innerWidth() { return N.viewport()[0]; }, get innerHeight() { return N.viewport()[1]; }, get outerWidth() { return N.viewport()[0]; }, get outerHeight() { return N.viewport()[1]; }, get scrollX() { return N.scrolled()[0]; }, get scrollY() { return N.scrolled()[1]; }, get pageXOffset() { return N.scrolled()[0]; }, get pageYOffset() { return N.scrolled()[1]; }, get event() { return undefined; } });
window.scroll = window.scrollTo;
for (const k of ["self", "parent", "top", "frames"]) Object.defineProperty(window, k, { get: () => window, configurable: k !== "top" });
/* element ids as global names: old pages do that. Slow, so only for names nothing else has */
Object.defineProperty(window, Symbol.toStringTag, { value: "Window", configurable: true });

/* onclick = f. The bindings answer with a function even when there is none, and pages ask "if (!window.onload)" */
const handlers = new WeakMap(), nothing = () => {};
for (const p of [P.Window, HTMLElementP, DocumentP, P.Element, NodeP]) for (const name of Object.getOwnPropertyNames(p)) {
	const d = name.startsWith("on") && Object.getOwnPropertyDescriptor(p, name);
	if (!d || !d.set) continue;
	const table = self => { let t = handlers.get(self); if (!t) handlers.set(self, t = {}); return t; };
	Object.defineProperty(p === P.Window ? window : p, name, { configurable: true, enumerable: true,
		get() { const self = this ?? window, t = handlers.get(self); if (t && name in t) return t[name]; return self !== window && self.nodeType === 1 && native.hasAttribute.call(self, name) ? d.get.call(self) : null; },
		set(f) {
			const self = this ?? window;
			if (typeof f !== "function") f = null;
			table(self)[name] = f;
			if (/move$/.test(name)) moves = true;
			if (/(enter|leave)$/.test(name)) hovers = true;
			if (self !== window) d.set.call(self, f || nothing);
			else if (throughDocument.has(name.slice(2))) { const type = name.slice(2); if (!table(self)["!" + type]) { table(self)["!" + type] = true; document.addEventListener(type, e => { const h = table(window)[name]; if (h && h.call(window, e) === false) e.preventDefault(); }); } }
		} });
}

for (const type of "error load animationstart animationend transitionend pointerdown pointerup pointermove pointerover pointerout pointerenter pointerleave touchstart touchend touchmove beforeinput focusin focusout".split(" ")) {
	const name = "on" + type;
	if (type !== "error" && (name in HTMLElementP && Object.getOwnPropertyDescriptor(HTMLElementP, name)?.set)) continue;
	const mine = new WeakMap();
	Object.defineProperty(ElementP, name, { configurable: true, enumerable: true, get() { return mine.get(this) || null; },
		set(f) { if (!mine.has(this)) this.addEventListener(type, e => { const h = mine.get(this); if (h && h.call(this, e) === false) e.preventDefault(); }); mine.set(this, typeof f === "function" ? f : null); } });
	delete HTMLElementP[name];
}

/* ---------- Intl: English, small ---------- */

if (!("Intl" in window)) {
	const digits = (n, least, most) => { let s = Math.abs(n).toFixed(Math.min(most, 20)); if (most > least && s.includes(".")) { s = s.replace(/0+$/, ""); const have = s.length - s.indexOf(".") - 1; s = have < least ? s + "0".repeat(least - have) : s.replace(/\.$/, ""); } return s; };
	const signs = { USD: "$", EUR: "\u20AC", GBP: "\u00A3", JPY: "\u00A5", THB: "\u0E3F", INR: "\u20B9", KRW: "\u20A9", CNY: "CN\u00A5" };
	const numberText = (n, o) => {
		n = typeof n === "bigint" ? n : Number(n);
		if (typeof n === "bigint") return String(n).replace(/\B(?=(\d{3})+$)/g, ",");
		if (Number.isNaN(n)) return "NaN";
		let tail = "";
		if (o.style === "percent") n *= 100, tail = "%";
		const money = o.style === "currency";
		let least = o.minimumFractionDigits ?? (money && !/JPY|KRW/.test(o.currency) ? 2 : 0), most = o.maximumFractionDigits ?? Math.max(least, money ? least : o.style === "percent" ? 0 : 3);
		if (o.notation === "compact") { const step = [[1e12, "T"], [1e9, "B"], [1e6, "M"], [1e3, "K"]].find(s => Math.abs(n) >= s[0]); if (step) n /= step[0], tail = step[1]; most = o.maximumFractionDigits ?? (Math.abs(n) < 100 ? 1 : 0); }
		if (o.maximumSignificantDigits && n) n = Number(n.toPrecision(o.maximumSignificantDigits)), most = Math.max(most, 0);
		if (!Number.isFinite(n)) return (n < 0 ? "-" : "") + "\u221E" + tail;
		let [whole, part] = digits(n, least, Math.max(least, most)).split(".");
		whole = whole.padStart(o.minimumIntegerDigits || 1, "0");
		if (o.useGrouping !== false) whole = whole.replace(/\B(?=(\d{3})+$)/g, ",");
		return (n < 0 ? "-" : o.signDisplay === "always" || (o.signDisplay === "exceptZero" && n) ? "+" : "") + (money ? signs[o.currency] || o.currency + "\u00A0" : "") + whole + (part ? "." + part : "") + tail + (o.style === "unit" ? " " + o.unit : "");
	};
	const months = "January February March April May June July August September October November December".split(" "), days = "Sunday Monday Tuesday Wednesday Thursday Friday Saturday".split(" ");
	const two = n => String(n).padStart(2, "0");
	const dateParts = (d, o) => { /* the clock of this computer has no time zone: everything is as in UTC */
		d = d === undefined ? new Date() : new Date(d);
		if (Number.isNaN(+d)) throw new RangeError("Invalid time value");
		o = { ...o };
		if (o.dateStyle) Object.assign(o, { full: { weekday: "long", month: "long", day: "numeric", year: "numeric" }, long: { month: "long", day: "numeric", year: "numeric" }, medium: { month: "short", day: "numeric", year: "numeric" }, short: { month: "numeric", day: "numeric", year: "2-digit" } }[o.dateStyle]);
		if (o.timeStyle) Object.assign(o, { hour: "numeric", minute: "2-digit" }, o.timeStyle === "short" ? {} : { second: "2-digit" });
		if (!o.weekday && !o.year && !o.month && !o.day && !o.hour && !o.minute && !o.second) o.year = o.month = o.day = "numeric";
		const out = [], put = (type, value) => out.push({ type, value: String(value) }), text = /^(long|short|narrow)$/.test(o.month);
		if (o.weekday) { put("weekday", o.weekday === "long" ? days[d.getDay()] : days[d.getDay()].slice(0, o.weekday === "narrow" ? 1 : 3)); if (o.month || o.day || o.year) put("literal", ", "); }
		if (o.month) { put("month", text ? (o.month === "long" ? months[d.getMonth()] : months[d.getMonth()].slice(0, o.month === "narrow" ? 1 : 3)) : o.month === "2-digit" ? two(d.getMonth() + 1) : d.getMonth() + 1); if (o.day || o.year) put("literal", text ? (o.day ? " " : " ") : "/"); }
		if (o.day) { put("day", o.day === "2-digit" ? two(d.getDate()) : d.getDate()); if (o.year) put("literal", text ? ", " : "/"); }
		if (o.year) put("year", o.year === "2-digit" ? two(d.getFullYear() % 100) : d.getFullYear());
		if (o.hour || o.minute || o.second) {
			const half = o.hour12 ?? !/^h2/.test(o.hourCycle || "");
			if (out.length) put("literal", o.dateStyle === "full" || o.dateStyle === "long" ? " at " : ", ");
			if (o.hour) { const h = half ? d.getHours() % 12 || 12 : d.getHours(); put("hour", o.hour === "2-digit" || !half ? two(h) : h); if (o.minute) put("literal", ":"); }
			if (o.minute) { put("minute", o.hour || o.minute === "2-digit" ? two(d.getMinutes()) : d.getMinutes()); if (o.second) put("literal", ":"); }
			if (o.second) put("second", two(d.getSeconds()));
			if (o.hour && half) { put("literal", " "); put("dayPeriod", d.getHours() < 12 ? "AM" : "PM"); }
			if (o.timeZoneName) { put("literal", " "); put("timeZoneName", "UTC"); }
		}
		return out;
	};
	const kind = (name, methods, extra = {}) => { const C = function (locales, o) { if (!new.target) return new C(locales, o); define(this, { __proto__: null, _o: { ...o } }); if (typeof methods.format === "function") define(this, { __proto__: null, format: methods.format.bind(this) }); };
		define(C.prototype, { ...methods, constructor: C, resolvedOptions() { return { locale: "en-US", numberingSystem: "latn", ...extra, ...this._o }; } }); Object.defineProperty(C, "name", { value: name }); C.supportedLocalesOf = l => [].concat(l || []).filter(x => /^en/.test(x)); return C; };
	const plural = (n, o) => { n = Math.abs(Number(n)); if (o.type === "ordinal") { const a = n % 10, b = n % 100; return a === 1 && b !== 11 ? "one" : a === 2 && b !== 12 ? "two" : a === 3 && b !== 13 ? "few" : "other"; } return n === 1 ? "one" : "other"; };
	const compare = o => (a, b) => { a = String(a), b = String(b); if (o.sensitivity === "base" || o.sensitivity === "accent") a = a.toLowerCase(), b = b.toLowerCase(); if (o.numeric) { const x = a.match(/\d+|\D+/g) || [], y = b.match(/\d+|\D+/g) || []; for (let i = 0; i < x.length && i < y.length; i++) { const d = /^\d/.test(x[i]) && /^\d/.test(y[i]) ? x[i] - y[i] : x[i].localeCompare(y[i]); if (d) return d < 0 ? -1 : 1; } return Math.sign(x.length - y.length); } const l = a.toLowerCase().localeCompare(b.toLowerCase()); return Math.sign(l || -a.localeCompare(b)); };
	const Intl = {
		NumberFormat: kind("NumberFormat", { format(n) { return numberText(n, this._o); }, formatToParts(n) { return [{ type: "literal", value: numberText(n, this._o) }]; }, formatRange(a, b) { return numberText(a, this._o) + "\u2013" + numberText(b, this._o); } }),
		DateTimeFormat: kind("DateTimeFormat", { format(d) { return dateParts(d, this._o).map(p => p.value).join(""); }, formatToParts(d) { return dateParts(d, this._o); }, formatRange(a, b) { return this.format(a) + " \u2013 " + this.format(b); } }, { calendar: "gregory", timeZone: "UTC" }),
		PluralRules: kind("PluralRules", { select(n) { return plural(n, this._o); } }), Collator: kind("Collator", { get compare() { return compare(this._o); } }),
		ListFormat: kind("ListFormat", { format(l) { l = [...l]; const w = this._o.type === "disjunction" ? "or" : "and"; return l.length < 2 ? l.join("") : l.length === 2 ? l.join(" " + w + " ") : l.slice(0, -1).join(", ") + ", " + w + " " + l.at(-1); } }),
		RelativeTimeFormat: kind("RelativeTimeFormat", { format(n, unit) { unit = String(unit).replace(/s$/, ""); if (this._o.numeric === "auto") { const w = { day: { "-1": "yesterday", 0: "today", 1: "tomorrow" } }[unit]; if (w && w[n]) return w[n]; if (Math.abs(n) <= 1 && unit !== "day" && !/second|minute|hour/.test(unit)) return (n < 0 ? "last " : n > 0 ? "next " : "this ") + unit; } const a = Math.abs(n), t = numberText(a, {}) + " " + unit + (a === 1 ? "" : "s"); return n < 0 || Object.is(n, -0) ? t + " ago" : "in " + t; } }),
		DisplayNames: kind("DisplayNames", { of(c) { return c; } }), Segmenter: kind("Segmenter", { segment(s) { let index = 0; const l = (this._o.granularity === "word" ? s.match(/[\p{L}\p{N}\p{M}]+|[^\p{L}\p{N}\p{M}]/gu) : s.match(/\P{M}\p{M}*/gu)) || []; return l.map(segment => { const r = { segment, index, input: s, isWordLike: /[\p{L}\p{N}]/u.test(segment) }; index += segment.length; return r; }); } }),
		Locale: class Locale { constructor(t) { this.baseName = String(t); const p = this.baseName.split("-"); this.language = p[0]; this.script = p.find(x => x.length === 4); this.region = p.slice(1).find(x => x.length === 2); } maximize() { return this; } minimize() { return this; } getTextInfo() { return { direction: /^(ar|he|fa|ur)$/.test(this.language) ? "rtl" : "ltr" }; } toString() { return this.baseName; } }, getCanonicalLocales: l => [].concat(l || []), supportedValuesOf: () => []
	};
	define(window, { __proto__: null, Intl });
	const dates = (o, need, fallback) => o && need.some(k => o[k]) ? o : { ...o, ...fallback };
	define(Number.prototype, { toLocaleString(l, o) { return numberText(Number(this), o || {}); } });
	define(BigInt.prototype, { toLocaleString(l, o) { return numberText(BigInt(this), o || {}); } });
	const day = ["weekday", "year", "month", "day", "dateStyle"], time = ["hour", "minute", "second", "timeStyle"], D = { year: "numeric", month: "numeric", day: "numeric" }, H = { hour: "numeric", minute: "2-digit", second: "2-digit" };
	const show = (d, o) => Number.isNaN(+d) ? "Invalid Date" : dateParts(d, o).map(p => p.value).join("");
	define(Date.prototype, { toLocaleString(l, o) { return show(this, dates(o, [...day, ...time], { ...D, ...H })); }, toLocaleDateString(l, o) { return show(this, dates(o, day, D)); }, toLocaleTimeString(l, o) { return show(this, dates(o, time, H)); } });
}

/* ---------- called by the browser ---------- */

const names = ["ctrlKey", "shiftKey", "altKey"];
/* where the focus was, and what was written there then */
let before = null, value = "";
const blur = e => {
	if (active === e) active = null;
	if (before === e && e.value !== value) fire(e, "change", Event, { bubbles: true });
	before = null;
	fire(e, "blur", FocusEvent); fire(e, "focusout", FocusEvent, { bubbles: true });
};
let lastKey = "";
native.listen.call(document, "keydown", e => { lastKey = e.key; if (e.isTrusted !== false) gesture = true; }, true);
/* events the browser itself makes */
const trusted = e => define(e, { __proto__: null, isTrusted: true });
const specials = {
	"!resize"() { fire(window, "resize", UIEvent); },
	"!enter"(e) { const f = e.form; if (e.value !== value && before === e) { value = e.value; fire(e, "change", Event, { bubbles: true }); } if (f) f.requestSubmit(f.querySelector("button:not([type]),button[type=submit],input[type=submit]")); },
	"!focus"(e) { active = before = e; value = e.value; fire(e, "focus", FocusEvent); fire(e, "focusin", FocusEvent, { bubbles: true }); },
	"!blur": blur,
	"!keyup"(e) { e.dispatchEvent(trusted(new KeyboardEvent("keyup", { bubbles: true, cancelable: true, key: lastKey }))); }
};
define(window, { __proto__: null, $$import: (from, name) => new Promise((yes, no) => N.module(from, String(name), (error, url) => error ? no(new TypeError(error + ": " + name)) : yes(N.load(url)))) });
N.ready({
	/* the page is read and its scripts have run */
	load() {
		state = "interactive";
		fire(document, "readystatechange");
		if (registry.size > 0 && document.documentElement) upgradeTree(document.documentElement);
		document.dispatchEvent(new Event("DOMContentLoaded", { bubbles: true }));
		emit(window, new Event("DOMContentLoaded"));
		setTimeout(() => {
			state = "complete";
			fire(document, "readystatechange");
			const body = document.body, on = body && attr(body, "onload");
			if (on && typeof window.onload !== "function") guard(() => (0, eval)("(function(event){" + on + "\n})").call(window, new Event("load")));
			for (const e of document.querySelectorAll("video,audio")) if (!mediaOf(e).src && !mediaOf(e).id) open(e);
			fire(window, "load");
			fire(window, "pageshow", PageTransitionEvent);
			if (here.includes("#")) toHash();
			const test = N.debug();
			if (test) setTimeout(() => guard(() => (0, eval)(test)), 10000);
		}, 0);
	},
	error(message, file) { emit(window, new ErrorEvent("error", { message, filename: file, cancelable: true })); },
	leave() { emit(window, new Event("pagehide")); emit(window, new Event("unload")); for (const f of leaving) guard(f); },
	fire(node, type) { if (type in specials) specials[type](node); else node.dispatchEvent(trusted(new Event(type, { bubbles: type === "input" || type === "change" }))); },
	module(url) { N.load(url).catch(e => { report(e); emit(window, new ErrorEvent("error", { message: String(e), filename: url, error: e, cancelable: true })); }); },
	importMap(text) { try { for (const [k, v] of Object.entries(JSON.parse(text).imports || {})) if (typeof v === "string") N.map(k, v); } catch (e) { report(e); } },
	mouse(node, type, clientX, clientY, pageX, pageY, mods) {
		if (type === "mousemove" && !moves) return true;
		const init = { bubbles: true, cancelable: true, composed: true, view: window, clientX, clientY, screenX: clientX, screenY: clientY, pageX, pageY, detail: type === "click" ? 1 : 0, buttons: type === "mousedown" ? 1 : 0, ctrlKey: !!(mods & 4096), shiftKey: !!(mods & 2048), altKey: !!(mods & 8192) };
		if (type !== "click") node.dispatchEvent(trusted(new PointerEvent(type.replace("mouse", "pointer"), init)));
		if (type === "mousedown") gesture = true;
		const r = node.dispatchEvent(trusted(new MouseEvent(type, init)));
		if (type === "click" && r !== false && /^(VIDEO|AUDIO)$/.test(node.nodeName) && node.hasAttribute("controls")) press(node, clientX, clientY);
		if (type === "mouseover" || type === "mouseout") /* the ones that do not bubble: every element that was entered or left */
			for (let n = node; n && n.nodeType === 1; n = n.parentNode) { const enter = type === "mouseover"; if (entered.has(n) === enter && enter) break; if (enter) entered.add(n); else entered.delete(n); if (hovers) { n.dispatchEvent(new MouseEvent(enter ? "mouseenter" : "mouseleave", init)); n.dispatchEvent(new PointerEvent(enter ? "pointerenter" : "pointerleave", init)); } }
		if (type === "mousedown" && active && !active.contains(node)) { const a = active; if (a !== before) blur(a); }
		return r;
	},
	submit(form, button) { const now = active; if (now && now === before && now.value !== value) { value = now.value; fire(now, "change", Event, { bubbles: true }); } return form.dispatchEvent(trusted(new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter: button }))); },
	clicked(node) {
		const e = node.nodeType === 1 ? node : node.parentNode;
		if (!e || !e.closest) return;
		const button = e.closest("button,input"), label = e.closest("label"), summary = e.closest("summary");
		if (button) { if (button.disabled) return; if (/^(submit|image)$/.test(button.type) && button.form) button.form.requestSubmit(button); else if (button.type === "reset" && button.form) button.form.reset(); return; }
		if (e.closest("a[href]")) { const a = e.closest("a[href]"); if (a.href) go(a.href); return; }
		if (label && !e.closest("select,textarea")) { const c = label.control; if (c && !c.disabled) { c.focus(); if (/^(checkbox|radio|submit|button)$/.test(c.type)) c.click(); } return; }
		if (summary && summary.parentNode && summary.parentNode.nodeName === "DETAILS") summary.parentNode.open = !summary.parentNode.open;
	},
	hash(url) { go(url); if (location.href === url) toHash(); }
}, tags);
const { ErrorEvent, PopStateEvent, HashChangeEvent, ProgressEvent, SubmitEvent, PageTransitionEvent, MessageEvent, FocusEvent, PointerEvent, KeyboardEvent } = window;
})();
