/*
 * Generics for the JavaScript binding in NetSurf
 *
 * The result of this *MUST* be setting a NetSurf object only.
 *
 * That object will then be absorbed into the global object as a hidden
 * object which is used by the rest of the bindings.
 *
 * myos: written again for QuickJS, where keys of a Proxy are always strings (or symbols), as the standard says.
 */

var NetSurf = (() => {
    const index = key => typeof key === "string" && /^(0|[1-9][0-9]*)$/.test(key) ? Number(key) : -1;
    const list = extra => ({
	has(target, key) {
	    const i = index(key);
	    return i >= 0 ? i < target.length : key in target || extra(target, key) !== undefined;
	},
	get(target, key) {
	    const i = index(key);
	    if (i >= 0) return i < target.length ? target.item(i) : undefined;
	    if (key in target) {
		const value = Reflect.get(target, key, target);
		return typeof value === "function" && key !== "constructor" ? value.bind(target) : value;
	    }
	    return extra(target, key);
	},
	ownKeys(target) {
	    const keys = Reflect.ownKeys(target);
	    for (let i = 0; i < target.length; i++) keys.push(String(i));
	    return keys;
	},
	getOwnPropertyDescriptor(target, key) {
	    const i = index(key);
	    if (i >= 0 && i < target.length) return { value: target.item(i), writable: false, enumerable: true, configurable: true };
	    return Reflect.getOwnPropertyDescriptor(target, key);
	}
    });
    const plain = list(() => undefined);
    const named = list((target, key) => (typeof key === "string" && target.getNamedItem(key)) || undefined);
    const known = new Set(("background backgroundColor backgroundImage border bottom clear color cursor display cssFloat font " +
	"fontFamily fontSize fontStyle fontWeight height left lineHeight listStyle margin marginBottom marginLeft " +
	"marginRight marginTop maxHeight maxWidth minHeight minWidth opacity overflow padding paddingBottom " +
	"paddingLeft paddingRight paddingTop position right textAlign textDecoration top verticalAlign " +
	"visibility whiteSpace width zIndex flex flexDirection flexWrap flexGrow justifyContent alignItems gap " +
	"gridTemplateColumns gridColumn gridRow borderRadius boxShadow transform transition animation " +
	"overflowX overflowY pointerEvents boxSizing objectFit aspectRatio order").split(" "));
    const kebab = key => key === "cssFloat" ? "float" : key.replace(/[A-Z]/g, c => "-" + c.toLowerCase());

    return {
	/* The make-proxy call for list-type objects */
	makeListProxy: inner => new Proxy(inner, plain),
	/* The make-proxy call for nodemap-type objects */
	makeNodeMapProxy: inner => new Proxy(inner, named),
	/* myos: element.style, backed by the style="" attribute */
	makeStyle(element) {
	    const read = () => {
		/* split at ; but not inside quotes or url(...) */
		const list = [];
		for (const part of (element.getAttribute("style") || "").match(/(?:[^;"'(]|"[^"]*"|'[^']*'|\([^)]*\)|["'(])+/g) || []) {
		    const colon = part.indexOf(":");
		    if (colon > 0) list.push([part.slice(0, colon).trim(), part.slice(colon + 1).trim()]);
		}
		return list;
	    };
	    const same = (a, b) => a.startsWith("--") ? a === b : a.toLowerCase() === b;
	    const find = name => {
		let value = "";
		for (const p of read()) if (same(p[0], name)) value = p[1];
		return value.replace(/\s*!\s*important$/i, "");
	    };
	    const write = (name, value) => {
		const list = read().filter(p => !same(p[0], name));
		value = value === null || value === undefined ? "" : String(value).trim();
		if (value !== "") list.push([name, value]);
		const text = list.map(p => p[0] + ": " + p[1] + ";").join(" ");
		if (text !== (element.getAttribute("style") || "")) element.setAttribute("style", text);
	    };
	    const lower = name => (name = String(name), name.startsWith("--") ? name : name.toLowerCase());
	    const methods = {
		getPropertyValue: name => find(lower(name)),
		getPropertyPriority: name => read().some(p => same(p[0], lower(name)) && /!\s*important$/i.test(p[1])) ? "important" : "",
		setProperty(name, value, priority) { write(lower(name), value && priority ? value + " !important" : value); },
		removeProperty(name) { const old = find(lower(name)); write(lower(name), ""); return old; },
		item: i => { const p = read()[i]; return p ? p[0] : ""; }
	    };
	    return new Proxy({}, {
		has: (target, key) => key === "cssText" || key in methods || known.has(key),
		get(target, key) {
		    if (typeof key !== "string") return undefined;
		    if (Object.hasOwn(methods, key)) return methods[key];
		    if (key === "cssText") return element.getAttribute("style") || "";
		    if (key === "length") return read().length;
		    const value = find(kebab(key));
		    /* undefined for what we do not know, so that feature tests stay honest */
		    return value !== "" || known.has(key) || known.has(key.replace(/-([a-z])/g, (m, c) => c.toUpperCase())) ? value : undefined;
		},
		set(target, key, value) {
		    if (key === "cssText") element.setAttribute("style", String(value));
		    else if (typeof key === "string") write(kebab(key), value);
		    return true;
		},
		deleteProperty: () => true
	    });
	},
	consoleFormatter(...args) {
	    const show = v => {
		if (typeof v === "string") return v;
		if (v instanceof Error) return v + "\n" + (v.stack || "");
		if (typeof v === "object" && v !== null) {
		    try {
			if (typeof v.nodeType === "number") return String(v);
			const seen = new Set();
			return JSON.stringify(v, (k, x) => typeof x === "object" && x !== null ? (seen.has(x) ? "(again)" : (seen.add(x), x)) : typeof x === "bigint" ? x + "n" : x);
		    } catch (e) { return Object.prototype.toString.call(v); }
		}
		return String(v);
	    };
	    if (typeof args[0] === "string" && args.length > 1) {
		const rest = args.slice(1);
		const text = args[0].replace(/%([sdifoOc%])/g, (all, kind) => {
		    if (kind === "%") return "%";
		    if (rest.length === 0) return all;
		    const v = rest.shift();
		    return kind === "s" ? show(v) : kind === "d" || kind === "i" ? String(parseInt(v, 10)) : kind === "f" ? String(parseFloat(v)) : kind === "c" ? "" : show(v);
		});
		return [text, ...rest.map(show)].join(" ");
	    }
	    return args.map(show).join(" ");
	}
    };
})();
