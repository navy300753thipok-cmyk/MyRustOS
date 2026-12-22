/*
 * Generics for Duktape binding in NetSurf
 *
 * The result of this *MUST* be setting a NetSurf object only.
 *
 * That object will then be absorbed into the global object as a hidden
 * object which is used by the rest of the bindings.
 */

var NetSurf = {
    /* The make-proxy call for list-type objects */
    makeListProxy: function(inner) {
	return new Proxy(inner, {
	    has: function(target, key) {
		if (typeof key == 'number') {
		    return (key >= 0) && (key < target.length);
		} else {
		    return key in target;
		}
	    },
	    get: function(target, key) {
		if (typeof key == 'number') {
		    return target.item(key);
		} else {
		    return target[key];
		}
	    },
	});
    },
    /* The make-proxy call for nodemap-type objects */
    makeNodeMapProxy: function(inner) {
	return new Proxy(inner, {
	    has: function(target, key) {
		if (typeof key == 'number') {
		    return (key >= 0) && (key < target.length);
		} else {
		    return target.getNamedItem(key) || (key in target);
		}
	    },
	    get: function(target, key) {
		if (typeof key == 'number') {
		    return target.item(key);
		} else {
		    var attr = target.getNamedItem(key);
		    if (attr) {
			return attr;
		    }
		    return target[key];
		}
	    },
	});
    },
    /* myos: element.style, backed by the style="" attribute */
    makeStyle: function(element) {
	var known = ("background backgroundColor backgroundImage border bottom clear color cursor display cssFloat font " +
	    "fontFamily fontSize fontStyle fontWeight height left lineHeight listStyle margin marginBottom marginLeft " +
	    "marginRight marginTop maxHeight maxWidth minHeight minWidth opacity overflow padding paddingBottom " +
	    "paddingLeft paddingRight paddingTop position right textAlign textDecoration top verticalAlign " +
	    "visibility whiteSpace width zIndex").split(" ");
	function kebab(key) {
	    if (key === "cssFloat") return "float";
	    return key.replace(/[A-Z]/g, function(c) { return "-" + c.toLowerCase(); });
	}
	function read() {
	    /* split at ; but not inside quotes or url(...) */
	    var parts = (element.getAttribute("style") || "").match(/(?:[^;"'(]|"[^"]*"|'[^']*'|\([^)]*\)|["'(])+/g) || [];
	    var list = [];
	    parts.forEach(function(part) {
		var colon = part.indexOf(":");
		if (colon > 0)
		    list.push([part.substring(0, colon).trim().toLowerCase(), part.substring(colon + 1).trim()]);
	    });
	    return list;
	}
	function find(name) {
	    var value = "";
	    read().forEach(function(p) { if (p[0] === name) value = p[1]; });
	    return value.replace(/\s*!\s*important$/i, "");
	}
	function write(name, value) {
	    var list = read().filter(function(p) { return p[0] !== name; });
	    value = (value === null || value === undefined) ? "" : String(value).trim();
	    if (value !== "") list.push([name, value]);
	    var text = list.map(function(p) { return p[0] + ": " + p[1] + ";"; }).join(" ");
	    if (text !== (element.getAttribute("style") || "")) element.setAttribute("style", text);
	}
	var methods = {
	    getPropertyValue: function(name) { return find(String(name).toLowerCase()); },
	    setProperty: function(name, value, priority) {
		write(String(name).toLowerCase(), value && priority ? value + " !important" : value);
	    },
	    removeProperty: function(name) {
		var old = find(String(name).toLowerCase());
		write(String(name).toLowerCase(), "");
		return old;
	    },
	    item: function(i) { var p = read()[i]; return p ? p[0] : ""; }
	};
	return new Proxy({}, {
	    has: function(target, key) {
		return key === "cssText" || key in methods || known.indexOf(key) >= 0;
	    },
	    get: function(target, key) {
		if (typeof key !== "string") return undefined;
		if (methods.hasOwnProperty(key)) return methods[key];
		if (key === "cssText") return element.getAttribute("style") || "";
		if (key === "length") return read().length;
		var value = find(kebab(key));
		/* undefined for what we do not know, so that feature tests stay honest */
		return (value !== "" || known.indexOf(key) >= 0 || known.map(kebab).indexOf(key) >= 0) ? value : undefined;
	    },
	    set: function(target, key, value) {
		if (key === "cssText") element.setAttribute("style", String(value));
		else if (typeof key === "string") write(kebab(key), value);
		return true;
	    }
	});
    },
    consoleFormatter: function Formatter() {

	if (arguments.length == 0) {
	    return new Array("");
	} else if (arguments.length == 1) {
	    return new Array(arguments[0].toString());
	}

	const target = arguments[0];
	const current = arguments[1];

	if (typeof target !== "string") {
	    return Array.from(arguments);
	}

	const offset = target.search("%");

	if (offset == -1 || offset >= (target.length - 1)) {
	    // We've a string, but the % either doesn't exist or is
	    // at the end of it, so give up
	    return Array.from(arguments);
	}

	const specifier = target[offset + 1];

	var converted = undefined;

	if (specifier === 's') {
	    // Stringification
	    converted = current.toString();
	} else if (specifier === 'd' || specifier === 'i') {
	    converted = parseInt(current, 10).toString();
	} else if (specifier === 'f') {
	    converted = parseFloat(current).toString();
	} else if (specifier === 'o') {
	    // TODO: Objectification?
	    converted = current.toString();
	} else if (specifier === 'O') {
	    // TODO: JSONification
	    converted = current.toString();
	}

	var result = new Array();

	if (converted !== undefined) {
	    // We converted it, so we need to absorb the formatted thing
	    // and move on
	    var newtarget = "";
	    if (offset > 0) {
		newtarget = target.substring(0, offset);
	    }
	    newtarget = newtarget + converted;
	    if (offset < target.length - 2) {
		newtarget = newtarget + target.substring(offset + 2, target.length);
	    }
	    result.push(newtarget);
	} else {
	    // Undefined, so we drop this argument and move on
	    result.push(target);
	}

	var i;
	for (i = 2; i < arguments.length; i++) {
	    result.push(arguments[i]);
	}

	if (result[0].search("%") == -1) {
	    return result;
	}

	if (result.length === 1) {
	    return result;
	}

	return Formatter.apply(result);
    }
};
