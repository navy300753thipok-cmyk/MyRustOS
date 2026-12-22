# minibison.py - a small stand-in for GNU bison, enough for nsgenbind's two grammars
#
# Reads a .y file, builds LALR(1) tables and writes NAME-parser.c / NAME-parser.h.
# Supported: %union %token %type %locations %parse-param %code [requires] %initial-action %{ %}, $$ $N @N.
# Rules that use the "error" token are dropped: a syntax error is printed and the parser returns 1.
#
# Usage: python tools/minibison.py GRAMMAR.y PREFIX OUTDIR       (PREFIX: nsgenbind or webidl)
import os
import re
import sys


def block(s, i):
    """s[i] == '{': return the index after the matching '}' (knows strings, chars and comments)."""
    depth = 0
    while i < len(s):
        if s.startswith("/*", i):
            i = s.index("*/", i) + 2
            continue
        if s.startswith("//", i):
            i = s.index("\n", i)
            continue
        c = s[i]
        if c in "\"'":
            i += 1
            while s[i] != c:
                i += 2 if s[i] == "\\" else 1
        elif c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    raise SystemExit("minibison: unbalanced {")


def read(path):
    s = open(path, encoding="utf-8").read()
    g = dict(top="", code="", requires="", initial="", union="", params=[], tokens=[], types={}, rules=[])
    i = 0
    while True:  # declarations
        m = re.compile(r"\s*(/\*.*?\*/|//[^\n]*)?", re.S).match(s, i)
        if m.end() > i:
            i = m.end()
            continue
        if s.startswith("%%", i):
            i += 2
            break
        if s.startswith("%{", i):
            j = s.index("%}", i)
            g["top"] += s[i + 2:j]
            i = j + 2
            continue
        word = re.compile(r"%[\w-]+").match(s, i)
        if not word:
            raise SystemExit(f"minibison: {path}: cannot read {s[i:i+40]!r}")
        name, i = word.group(), word.end()
        if name in ("%code", "%union", "%initial-action", "%parse-param"):
            j = s.index("{", i)
            qualifier, i = s[i:j].strip(), block(s, j)
            body = s[j + 1:i - 1]
            if name == "%code":
                g["requires" if qualifier == "requires" else "code"] += body
            elif name == "%union":
                g["union"] = body
            elif name == "%initial-action":
                g["initial"] = body
            else:
                g["params"].append(body.strip())
        else:
            j = s.index("\n", i)
            line, i = s[i:j], j
            m = re.match(r"\s*(?:<(\w+)>)?(.*)", line)
            for sym in re.findall(r"\w+", m.group(2)) if name in ("%token", "%type") else []:
                if name == "%token":
                    g["tokens"].append(sym)
                if m.group(1):
                    g["types"][sym] = m.group(1)
    # rules
    toks = []
    while i < len(s) and not s.startswith("%%", i):
        m = re.compile(r"\s+|/\*.*?\*/|//[^\n]*", re.S).match(s, i)
        if m:
            i = m.end()
        elif s[i] == "{":
            j = block(s, i)
            toks.append(("act", s[i:j], s.count("\n", 0, i) + 1))
            i = j
        else:
            m = re.compile(r"'(?:\\.|[^'])'|\w+|[:|;]").match(s, i)
            if not m:
                raise SystemExit(f"minibison: {path}: bad rule text {s[i:i+40]!r}")
            toks.append(("sym" if m.group() not in ":|;" else m.group(), m.group(), 0))
            i = m.end()
    k = 0
    while k < len(toks):
        lhs = toks[k][1]
        if toks[k][0] == ";":
            k += 1
            continue
        assert toks[k + 1][0] == ":", (path, toks[k:k + 3])
        k += 2
        rhs, act = [], None
        while True:
            kind = toks[k][0] if k < len(toks) else ";"
            new_rule = kind == "sym" and k + 1 < len(toks) and toks[k + 1][0] == ":"  # the ';' was left out
            if kind in ("|", ";") or new_rule:
                if "error" not in rhs:
                    g["rules"].append((lhs, tuple(rhs), act))
                rhs, act = [], None
                if new_rule:
                    break
                k += 1
                if kind == ";":
                    break
                continue
            assert act is None, "mid-rule actions are not supported"
            if kind == "act":
                act = toks[k][1:]
            else:
                rhs.append(toks[k][1])
            k += 1
    return g


def tables(g):
    rules = [("$accept", (g["rules"][0][0], "$end"), None)] + g["rules"]
    nonterms = list(dict.fromkeys(r[0] for r in rules))
    ntset = set(nonterms)
    terms = ["$end"] + g["tokens"]
    for _, rhs, _ in rules:
        for x in rhs:
            if x not in ntset and x not in terms:
                if x[0] != "'":
                    raise SystemExit(f"minibison: {x} is not defined")
                terms.append(x)
    by_lhs = {}
    for n, r in enumerate(rules):
        by_lhs.setdefault(r[0], []).append(n)
    nullable, first = set(), {t: {t} for t in terms}
    first.update({n: set() for n in nonterms})
    changed = True
    while changed:
        changed = False
        for lhs, rhs, _ in rules:
            before = len(first[lhs]), lhs in nullable
            for x in rhs:
                first[lhs] |= first[x]
                if x not in nullable:
                    break
            else:
                nullable.add(lhs)
            changed |= before != (len(first[lhs]), lhs in nullable)

    # LR(1) items merged by LR(0) core: propagate lookaheads until nothing changes (LALR)
    def closure(kernel):
        items = {k: set(v) for k, v in kernel.items()}
        work = list(items)
        while work:
            n, dot = item = work.pop()
            rhs = rules[n][1]
            if dot == len(rhs) or rhs[dot] not in ntset:
                continue
            look, rest = set(), rhs[dot + 1:]
            for x in rest:
                look |= first[x]
                if x not in nullable:
                    break
            else:
                look |= items[item]
            for m in by_lhs[rhs[dot]]:
                if (m, 0) not in items:
                    items[(m, 0)] = set(look)
                    work.append((m, 0))
                elif not look <= items[(m, 0)]:
                    items[(m, 0)] |= look
                    work.append((m, 0))
        return items

    states, index, gotos = [{(0, 0): set()}], {frozenset([(0, 0)]): 0}, [{}]
    work = [0]
    while work:
        s = work.pop()
        moves = {}
        for (n, dot), look in closure(states[s]).items():
            if dot < len(rules[n][1]):
                moves.setdefault(rules[n][1][dot], {}).setdefault((n, dot + 1), set()).update(look)
        for x, kernel in moves.items():
            key = frozenset(kernel)
            if key not in index:
                index[key] = len(states)
                states.append(kernel)
                gotos.append({})
                work.append(index[key])
            else:
                old, grew = states[index[key]], False
                for item, look in kernel.items():
                    grew |= not look <= old[item]
                    old[item] |= look
                if grew and index[key] not in work:
                    work.append(index[key])
            gotos[s][x] = index[key]
    action, default, sr, rr = [], [], 0, 0
    for s, kernel in enumerate(states):
        row = {t: gotos[s][t] + 1 for t in gotos[s] if t not in ntset}
        reduces = {}
        for (n, dot), look in closure(kernel).items():
            if dot == len(rules[n][1]) and n:
                for t in look:
                    if t in row:
                        sr += 1  # like bison: shift wins
                    elif t in reduces:
                        rr += 1  # like bison: the earlier rule wins
                        reduces[t] = min(reduces[t], n)
                    else:
                        reduces[t] = n
        used = set(reduces.values())
        # only one thing to do: reduce without reading the next token (bison does this too)
        default.append(used.pop() if len(used) == 1 and not row else 0)
        row.update({t: -n for t, n in reduces.items()})
        action.append(row)
    return rules, terms, nonterms, action, default, gotos, sr, rr


def main():
    path, prefix, out = sys.argv[1:]
    g = read(path)
    rules, terms, nonterms, action, default, gotos, sr, rr = tables(g)
    P = prefix.upper()
    enum = ", ".join(f"{t} = {258 + i}" for i, t in enumerate(g["tokens"]))
    names = [re.match(r".*?(\w+)$", p).group(1) for p in g["params"]]
    if g["requires"]:
        ltype = g["requires"] + f"\ntypedef YYLTYPE {P}_LTYPE;\n"
    else:
        ltype = f"typedef struct {P}_LTYPE {{ int first_line, first_column, last_line, last_column; }} {P}_LTYPE;\n"
    ltype += f"#define {P}_LTYPE_IS_DECLARED 1\n#define {P}_STYPE_IS_DECLARED 1\n"
    with open(os.path.join(out, prefix + "-parser.h"), "w") as f:
        f.write(f"/* made by tools/minibison.py from {os.path.basename(path)} */\n#ifndef {P}_PARSER_H\n#define {P}_PARSER_H\n"
                f"{ltype}typedef union {P}_STYPE {{{g['union']}}} {P}_STYPE;\nenum {{ {enum} }};\n"
                f"extern int {prefix}_debug;\nint {prefix}_parse({', '.join(g['params'])});\n#endif\n")
    ty = lambda s: "." + g["types"][s] if s in g["types"] else ""
    src = os.path.abspath(path).replace("\\", "/")
    cases = []
    for n, (lhs, rhs, act) in enumerate(rules):
        if not act:
            continue
        size = len(rhs)
        body = re.sub(r"\$\$|\$(\d+)|@(\d+)", lambda m: f"(yyval{ty(lhs)})" if m.group() == "$$"
                      else f"(yyvsp[{int(m.group(1)) - size}]{ty(rhs[int(m.group(1)) - 1])})" if m.group(1)
                      else f"(yylsp[{int(m.group(2)) - size}])", act[0])
        cases.append(f"case {n}:\n#line {act[1]} \"{src}\"\n{body}\nbreak;\n")
    nums = lambda rows: "{" + ",\n".join("{" + ",".join(map(str, r)) + "}" for r in rows) + "}"
    code = lambda t: 0 if t == "$end" else 258 + g["tokens"].index(t) if t[0] != "'" else t
    with open(os.path.join(out, prefix + "-parser.c"), "w") as f:
        f.write(f'''/* made by tools/minibison.py from {os.path.basename(path)} */
#include <stdio.h>
#include <stdlib.h>
#include "{prefix}-parser.h"
#define YYSTYPE {P}_STYPE
{"" if g["requires"] else f"#define YYLTYPE {P}_LTYPE"}
#define yylloc {prefix}_loc
{g["top"]}
{g["code"]}
#define YYABORT return 1
#define YYRHSLOC(Rhs, K) ((Rhs)[K])
#ifndef YYLLOC_DEFAULT
#define YYLLOC_DEFAULT(Current, Rhs, N) do if (N) {{ \\
	(Current).first_line = YYRHSLOC(Rhs, 1).first_line; (Current).first_column = YYRHSLOC(Rhs, 1).first_column; \\
	(Current).last_line = YYRHSLOC(Rhs, N).last_line; (Current).last_column = YYRHSLOC(Rhs, N).last_column; \\
	}} else {{ (Current).first_line = (Current).last_line = YYRHSLOC(Rhs, 0).last_line; \\
	(Current).first_column = (Current).last_column = YYRHSLOC(Rhs, 0).last_column; }} while (0)
#endif
#define DEPTH 20000
int {prefix}_debug;
int {prefix}_lex(YYSTYPE *, YYLTYPE *);
static const int term_code[] = {{{",".join(str(code(t)) for t in terms)}}};
static const char *const term_name[] = {{{",".join('"' + t + '"' for t in terms)}}};
static const short rule_len[] = {{{",".join(str(len(r[1])) for r in rules)}}};
static const short rule_lhs[] = {{{",".join(str(nonterms.index(r[0])) for r in rules)}}};
static const short default_rule[] = {{{",".join(map(str, default))}}};
/* >0: go to state n-1 after reading the token, <0: apply rule -n, 0: syntax error */
static const short action[][{len(terms)}] = {nums([[a.get(t, 0) for t in terms] for a in action])};
static const short go[][{len(nonterms)}] = {nums([[a.get(t, 0) for t in nonterms] for a in gotos])};

int {prefix}_parse({", ".join(g["params"])})
{{
	static YYSTYPE vs[DEPTH];
	static YYLTYPE ls[DEPTH];
	static short ss[DEPTH];
	YYSTYPE yylval, yyval;
	YYLTYPE yylloc = {{0}}, yylocv = {{0}};
	int top = 0, tok = -1;
	yylloc.first_line = yylloc.last_line = yylloc.first_column = yylloc.last_column = 1;
	{{ {g["initial"]} }}
	ss[0] = 0;
	ls[0] = yylloc;
	for (;;) {{
		int act = -default_rule[ss[top]];
		if (act == 0) {{
			if (tok < 0) {{
				int code = {prefix}_lex(&yylval, &yylloc);
				int count = sizeof term_code / sizeof term_code[0];
				for (tok = 0; tok < count && term_code[tok] != code; tok++);
				if (tok == count) {{
					fprintf(stderr, "line %d: unexpected character %d\\n", yylloc.first_line, code);
					return 1;
				}}
			}}
			if (tok == 0 && action[ss[top]][0] == {next(a["$end"] for a in action if a.get("$end", 0) > 0)})
				return 0;
			act = action[ss[top]][tok];
		}}
		if (act == 0) {{
			char text[200];
			snprintf(text, sizeof text, "syntax error, unexpected %s", term_name[tok]);
			{prefix}_error(&yylloc, {", ".join(names)}, text);
			fprintf(stderr, "%d: %s\\n", yylloc.first_line, errtxt);
			return 1;
		}}
		if (act > 0) {{
			if (++top == DEPTH) {{ fprintf(stderr, "parser stack is full\\n"); return 1; }}
			ss[top] = act - 1;
			vs[top] = yylval;
			ls[top] = yylloc;
			tok = -1;
			continue;
		}}
		int rule = -act, len = rule_len[rule];
		YYSTYPE *yyvsp = vs + top;
		YYLTYPE *yylsp = ls + top;
		yyval = yyvsp[len ? 1 - len : 0];
		YYLLOC_DEFAULT(yylocv, (yylsp - len), len);
		switch (rule) {{
{"".join(cases)}
		}}
		top -= len;
		if (top + 1 == DEPTH) {{ fprintf(stderr, "parser stack is full\\n"); return 1; }}
		ss[top + 1] = go[ss[top]][rule_lhs[rule]];
		top++;
		vs[top] = yyval;
		ls[top] = yylocv;
	}}
}}
''')
    print(f"{prefix}: {len(rules)} rules, {len(action)} states, {sr} shift/reduce, {rr} reduce/reduce")


main()
