/*
 * webfont_myos.c - reads the font files of web pages: WOFF2, WOFF and TrueType (My Rust OS port of NetSurf; GPL v2)
 *
 * Nothing here knows NetSurf, so tools/webfonttest can try it on Windows. The files come from strangers: every read
 * goes through a function that looks at the end first, and every size is limited.
 *
 *   file -> brotli / inflate -> tables -> outline of a letter (lines and curves) -> picture with 256 greys
 *
 * brotli.bin = the word list and the tables every Brotli decoder needs (RFC 7932), taken from Google's brotli (MIT).
 * Not here: CFF outlines (.otf), the variations of variable fonts (the letters are the ones of the default weight).
 */
#include <math.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "webfont_myos.h"

#ifndef BROTLI_BIN
#include "font-path.h"
#endif

__asm__(
#ifdef _WIN32
	".section .rdata,\"dr\"\n"
#else
	".section .rodata.brotli,\"a\"\n"
#endif
	".balign 4\n.globl brotli_bin\nbrotli_bin:\n.incbin \"" BROTLI_BIN "\"\n.text\n");
extern const uint8_t brotli_bin[];
#define WORDS brotli_bin			/* 122784 bytes */
#define SIZE_BITS (brotli_bin + 122784)		/* how many words of each length: 1 << this */
#define AFFIX_AT (brotli_bin + 122816)		/* 50 x u16 */
#define AFFIXES (brotli_bin + 122916)
#define TRANSFORMS (brotli_bin + 123136)	/* 121 x prefix, what, suffix */
#define CONTEXTS (brotli_bin + 123499)		/* 4 ways x 2 x 256 */

#define LIMIT (24 << 20) /* no font needs more */

/* ---------- bits, lowest first ---------- */

struct bits { const uint8_t *p; size_t n, at; uint64_t hold; int have; int beyond; };

static void fill(struct bits *b)
{
	while (b->have <= 48) {
		if (b->at < b->n)
			b->hold |= (uint64_t)b->p[b->at++] << b->have;
		else
			b->beyond++; /* zeros after the end; too many = broken */
		b->have += 8;
	}
}
static uint32_t get(struct bits *b, int n)
{
	uint32_t v;
	if (n == 0)
		return 0;
	fill(b);
	v = b->hold & (((uint64_t)1 << n) - 1);
	b->hold >>= n;
	b->have -= n;
	return v;
}
static bool ended(const struct bits *b) { return b->beyond * 8 > b->have; }
/* the bytes behind the bits: go back to where the next whole byte starts */
static void to_bytes(struct bits *b)
{
	int whole;
	get(b, b->have % 8);
	whole = b->have / 8 - b->beyond;
	if (whole > 0)
		b->at -= whole;
	b->hold = 0;
	b->have = 0;
	b->beyond = 0;
}

/* ---------- prefix codes (Brotli and deflate) ---------- */

#define ROOT 9
#define LONGEST 15
struct code {
	uint16_t fast[1 << ROOT];	/* length << 12 is not enough for 15: symbol, and lengths beside it */
	uint8_t bits[1 << ROOT];	/* 0 = longer than ROOT */
	uint16_t count[LONGEST + 1];
	uint16_t *symbols;		/* in order of their codes */
	int single;			/* >= 0: the only symbol, takes no bits */
};

static unsigned turned(unsigned v, int n)
{
	unsigned r = 0;
	while (n-- > 0)
		r = r << 1 | (v & 1), v >>= 1;
	return r;
}

/* false = the lengths do not make a code. loose: deflate allows a distance code with holes */
static bool make_code(struct code *c, const uint8_t *lengths, int n, bool loose)
{
	uint16_t next[LONGEST + 2], first[LONGEST + 2];
	int left = 1, used = 0, last = 0;

	memset(c, 0, sizeof(*c));
	c->single = -1;
	for (int i = 0; i < n; i++)
		if (lengths[i] != 0)
			c->count[lengths[i]]++, used++, last = i;
	c->symbols = malloc(sizeof(uint16_t) * (used + 1));
	if (c->symbols == NULL)
		return false;
	if (used <= 1 && !loose) {
		c->single = last;
		return used == 1;
	}
	for (int l = 1; l <= LONGEST; l++) {
		left = left * 2 - c->count[l];
		if (left < 0)
			return false;
	}
	if (left > 0 && !loose)
		return false;
	next[1] = 0;
	first[1] = 0;
	for (int l = 1; l <= LONGEST; l++) {
		next[l + 1] = next[l] + c->count[l];
		first[l + 1] = (first[l] + c->count[l]) << 1;
	}
	for (int i = 0; i < n; i++) {
		int l = lengths[i];
		if (l == 0)
			continue;
		c->symbols[next[l]++] = i;
		if (l <= ROOT)
			for (unsigned k = turned(first[l], l); k < 1 << ROOT; k += 1 << l)
				c->fast[k] = i, c->bits[k] = l;
		first[l]++;
	}
	return true;
}

static int symbol(struct bits *b, const struct code *c)
{
	int code = 0, first = 0, index = 0;
	unsigned k;

	if (c->single >= 0)
		return c->single;
	if (b->have < LONGEST)
		fill(b);
	k = b->hold & ((1 << ROOT) - 1);
	if (c->bits[k] != 0) {
		b->hold >>= c->bits[k];
		b->have -= c->bits[k];
		return c->fast[k];
	}
	for (int l = 1; l <= LONGEST; l++) {
		code |= b->hold & 1;
		b->hold >>= 1;
		b->have--;
		if (code - c->count[l] < first)
			return c->symbols[index + code - first];
		index += c->count[l];
		first = (first + c->count[l]) << 1;
		code <<= 1;
	}
	b->beyond = 1000; /* broken */
	return 0;
}

/* ---------- Brotli (RFC 7932) ---------- */

struct codes { struct code *all; int n; };

static void free_codes(struct codes *c)
{
	for (int i = 0; i < c->n; i++)
		free(c->all[i].symbols);
	free(c->all);
	c->all = NULL;
	c->n = 0;
}

static bool read_code(struct bits *b, struct code *c, int alphabet)
{
	static const uint8_t order[18] = { 1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15 };
	static const uint8_t short_bits[16] = { 2, 2, 2, 3, 2, 2, 2, 4, 2, 2, 2, 3, 2, 2, 2, 4 };
	static const uint8_t short_value[16] = { 0, 4, 3, 2, 0, 4, 3, 1, 0, 4, 3, 2, 0, 4, 3, 5 };
	uint8_t lengths[1200], first[18] = { 0 };
	struct code helper;
	int skip = get(b, 2), room, i = 0, before = 8, repeat = 0, repeated = -1;
	bool ok;

	memset(lengths, 0, sizeof(lengths));
	if (alphabet > (int)sizeof(lengths))
		return false;
	if (skip == 1) {
		static const uint8_t shapes[5][4] = { { 1 }, { 1, 1 }, { 1, 2, 2 }, { 2, 2, 2, 2 }, { 1, 2, 3, 3 } };
		int n = get(b, 2) + 1, width = 0, s[4], shape;
		while ((alphabet - 1) >> width)
			width++;
		for (int k = 0; k < n; k++) {
			s[k] = get(b, width);
			if (s[k] >= alphabet)
				return false;
			for (int m = 0; m < k; m++)
				if (s[m] == s[k])
					return false;
		}
		shape = n - 1;
		if (n == 4 && get(b, 1))
			shape = 4;
		for (int k = 0; k < n; k++)
			lengths[s[k]] = shapes[shape][k];
		return make_code(c, lengths, alphabet, false);
	}
	room = 32;
	for (int k = skip, seen = 0; k < 18 && room > 0; k++) {
		fill(b);
		int v = b->hold & 15;
		get(b, short_bits[v]);
		first[order[k]] = short_value[v];
		if (short_value[v] != 0)
			room -= 32 >> short_value[v], seen++;
		if (k == 17 && seen != 1 && room > 0)
			return false;
	}
	if (room < 0)
		return false;
	if (!make_code(&helper, first, 18, false)) {
		free(helper.symbols);
		return false;
	}
	room = 32768;
	while (i < alphabet && room > 0 && !ended(b)) {
		int s = symbol(b, &helper);
		if (s < 16) {
			lengths[i++] = s;
			repeated = -1;
			if (s != 0)
				before = s, room -= 32768 >> s;
			continue;
		}
		int extra = s - 14, value = s == 16 ? before : 0, old;
		if (repeated != s)
			repeat = 0;
		repeated = s;
		old = repeat;
		if (repeat > 0)
			repeat = (repeat - 2) << extra;
		repeat += get(b, extra) + 3;
		if (repeat - old > alphabet - i) {
			room = -1;
			break;
		}
		for (int k = old; k < repeat; k++) {
			lengths[i++] = value;
			if (value != 0)
				room -= 32768 >> value;
		}
	}
	free(helper.symbols);
	ok = room == 0 && make_code(c, lengths, alphabet, false);
	return ok;
}

static bool read_codes(struct bits *b, struct codes *c, int n, int alphabet)
{
	c->all = calloc(n, sizeof(struct code));
	if (c->all == NULL)
		return false;
	for (int i = 0; i < n; i++) {
		c->n = i + 1;
		if (!read_code(b, &c->all[i], alphabet) || ended(b))
			return false;
	}
	return true;
}

static int small_count(struct bits *b)
{
	int n;
	if (!get(b, 1))
		return 1;
	n = get(b, 3);
	return (1 << n) + 1 + get(b, n);
}

/* which code to use for which context */
static uint8_t *read_map(struct bits *b, int size, int *codes)
{
	uint8_t *map = calloc(size, 1);
	struct code c = { .symbols = NULL };
	int runs = 0, i = 0;

	*codes = small_count(b);
	if (map == NULL || *codes == 1)
		return map;
	if (get(b, 1))
		runs = get(b, 4) + 1;
	if (!read_code(b, &c, *codes + runs))
		goto bad;
	while (i < size) {
		int s = symbol(b, &c);
		if (ended(b))
			goto bad;
		if (s > 0 && s <= runs) {
			int n = (1 << s) + get(b, s);
			if (n > size - i)
				goto bad;
			i += n;
		} else {
			map[i++] = s == 0 ? 0 : s - runs;
		}
	}
	if (get(b, 1)) { /* the numbers say how far back in the list of last used ones */
		uint8_t list[256];
		for (int k = 0; k < 256; k++)
			list[k] = k;
		for (int k = 0; k < size; k++) {
			int at = map[k];
			uint8_t v = list[at];
			map[k] = v;
			memmove(list + 1, list, at);
			list[0] = v;
		}
	}
	free(c.symbols);
	return map;
bad:
	free(c.symbols);
	free(map);
	return NULL;
}

/* literals, commands and distances come in blocks, each kind of block with codes of its own */
struct blocks { int types, type, before; uint32_t left; struct codes type_code, length_code; };

static uint32_t block_length(struct bits *b, const struct blocks *k)
{
	static const uint16_t base[26] = { 1, 5, 9, 13, 17, 25, 33, 41, 49, 65, 81, 97, 113, 145, 177, 209, 241, 305, 369, 497, 753, 1265, 2289, 4337, 8433, 16625 };
	static const uint8_t extra[26] = { 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 7, 8, 9, 10, 11, 12, 13, 24 };
	int s = symbol(b, &k->length_code.all[0]);
	return base[s] + get(b, extra[s]);
}
static bool read_blocks(struct bits *b, struct blocks *k)
{
	k->types = small_count(b);
	k->type = 0;
	k->before = 1;
	k->left = 1 << 28;
	if (k->types < 2)
		return true;
	if (!read_codes(b, &k->type_code, 1, k->types + 2) || !read_codes(b, &k->length_code, 1, 26))
		return false;
	k->left = block_length(b, k);
	return true;
}
static void next_block(struct bits *b, struct blocks *k)
{
	int s, type;
	if (k->types < 2) {
		k->left = 1 << 28;
		return;
	}
	s = symbol(b, &k->type_code.all[0]);
	type = s == 0 ? k->before : s == 1 ? k->type + 1 : s - 2;
	if (type >= k->types)
		type -= k->types;
	k->before = k->type;
	k->type = type;
	k->left = block_length(b, k);
}

static int raise(uint8_t *p, int left)
{
	if (p[0] < 0xc0) {
		if (p[0] >= 'a' && p[0] <= 'z')
			p[0] ^= 32;
		return 1;
	}
	if (p[0] < 0xe0) {
		if (left > 1)
			p[1] ^= 32;
		return 2;
	}
	if (left > 2)
		p[2] ^= 5;
	return 3;
}

/* a word of the list, changed a little: capital letter, " the " in front ... Returns its length, -1 = no such word */
static int word(uint8_t *out, size_t room, int length, uint32_t number)
{
	uint8_t made[64];
	const uint8_t *from = WORDS, *t, *affix;
	int n = 0, count, what, start;
	uint32_t change;

	if (length < 4 || length > 24)
		return -1;
	for (int i = 4; i < length; i++)
		from += i << SIZE_BITS[i];
	change = number >> SIZE_BITS[length];
	if (change >= 121)
		return -1;
	from += length * (number & ((1u << SIZE_BITS[length]) - 1));
	t = TRANSFORMS + change * 3;
	what = t[1];
	count = length;
	affix = AFFIXES + (AFFIX_AT[t[0] * 2] | AFFIX_AT[t[0] * 2 + 1] << 8);
	memcpy(made, affix + 1, affix[0]);
	n = affix[0];
	if (what >= 1 && what <= 9)
		count -= what;
	else if (what >= 12 && what <= 20)
		from += what - 11, count -= what - 11;
	start = n;
	if (count > 0) {
		memcpy(made + n, from, count);
		n += count;
	}
	if (count > 0 && what == 10)
		raise(made + start, count);
	if (what == 11)
		for (int i = 0; i < count;)
			i += raise(made + start + i, count - i);
	affix = AFFIXES + (AFFIX_AT[t[2] * 2] | AFFIX_AT[t[2] * 2 + 1] << 8);
	memcpy(made + n, affix + 1, affix[0]);
	n += affix[0];
	if ((size_t)n > room)
		return -1;
	memcpy(out, made, n);
	return n;
}

uint8_t *myos_brotli(const uint8_t *data, size_t length, size_t most, size_t *size)
{
	static const uint16_t insert_base[24] = { 0, 1, 2, 3, 4, 5, 6, 8, 10, 14, 18, 26, 34, 50, 66, 98, 130, 194, 322, 578, 1090, 2114, 6210, 22594 };
	static const uint8_t insert_bits[24] = { 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 12, 14, 24 };
	static const uint16_t copy_base[24] = { 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 14, 18, 22, 30, 38, 54, 70, 102, 134, 198, 326, 582, 1094, 2118 };
	static const uint8_t copy_bits[24] = { 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10, 24 };
	static const uint8_t cell_insert[11] = { 0, 0, 0, 0, 8, 8, 0, 16, 8, 16, 16 }, cell_copy[11] = { 0, 8, 0, 8, 0, 8, 16, 0, 16, 8, 16 };
	struct bits b = { data, length, 0, 0, 0, 0 };
	uint8_t *out = NULL;
	size_t at = 0, room = 0, window;
	uint32_t last[4] = { 4, 11, 15, 16 }; /* newest first */
	int n;
	bool final = false, ok = false;

	if (!get(&b, 1))
		n = 16;
	else if ((n = get(&b, 3)) != 0)
		n += 17;
	else if ((n = get(&b, 3)) == 1)
		return NULL;
	else
		n = n == 0 ? 17 : n + 8;
	window = ((size_t)1 << n) - 16;

	while (!final) {
		struct blocks lit = { 0 }, cmd = { 0 }, dist = { 0 };
		struct codes lits = { 0 }, cmds = { 0 }, dists = { 0 };
		uint8_t *modes = NULL, *lit_map = NULL, *dist_map = NULL;
		size_t end, count = 0;
		int nibbles, postfix, direct, trees;
		bool good = false;

		final = get(&b, 1);
		if (final && get(&b, 1))
			break;
		nibbles = get(&b, 2) + 4;
		if (nibbles == 7) { /* something that is not data */
			int bytes;
			if (get(&b, 1))
				goto out;
			bytes = get(&b, 2);
			count = bytes > 0 ? get(&b, bytes * 8) + 1 : 0;
			to_bytes(&b);
			if (count > b.n - b.at)
				goto out;
			b.at += count;
			continue;
		}
		count = (size_t)get(&b, nibbles * 4) + 1;
		if (count > most - at || ended(&b))
			goto out;
		end = at + count;
		if (end > room) {
			uint8_t *more = realloc(out, end);
			if (more == NULL)
				goto out;
			out = more;
			room = end;
		}
		if (!final && get(&b, 1)) { /* not packed */
			to_bytes(&b);
			if (count > b.n - b.at)
				goto out;
			memcpy(out + at, data + b.at, count);
			b.at += count;
			at = end;
			continue;
		}
		if (!read_blocks(&b, &lit) || !read_blocks(&b, &cmd) || !read_blocks(&b, &dist))
			goto done;
		postfix = get(&b, 2);
		direct = get(&b, 4) << postfix;
		modes = malloc(lit.types);
		if (modes == NULL)
			goto done;
		for (int i = 0; i < lit.types; i++)
			modes[i] = get(&b, 2);
		lit_map = read_map(&b, lit.types * 64, &trees);
		if (lit_map == NULL)
			goto done;
		n = trees;
		dist_map = read_map(&b, dist.types * 4, &trees);
		if (dist_map == NULL || !read_codes(&b, &lits, n, 256) || !read_codes(&b, &cmds, cmd.types, 704) ||
				!read_codes(&b, &dists, trees, 16 + direct + (48 << postfix)))
			goto done;

		while (at < end) {
			int s, ins, cop, code;
			size_t insert, copy, distance, far;

			if (ended(&b))
				goto done;
			if (cmd.left == 0)
				next_block(&b, &cmd);
			cmd.left--;
			s = symbol(&b, &cmds.all[cmd.type]);
			ins = cell_insert[s >> 6] + ((s >> 3) & 7);
			cop = cell_copy[s >> 6] + (s & 7);
			insert = insert_base[ins] + (size_t)get(&b, insert_bits[ins]);
			copy = copy_base[cop] + (size_t)get(&b, copy_bits[cop]);
			if (insert > end - at)
				goto done;
			for (; insert > 0; insert--) {
				const uint8_t *way;
				int p1 = at > 0 ? out[at - 1] : 0, p2 = at > 1 ? out[at - 2] : 0;
				if (lit.left == 0)
					next_block(&b, &lit);
				lit.left--;
				way = CONTEXTS + modes[lit.type] * 512;
				out[at++] = symbol(&b, &lits.all[lit_map[lit.type * 64 + (way[p1] | way[256 + p2])]]);
			}
			if (ended(&b))
				goto done;
			if (at == end)
				break;
			code = 0;
			if (s >= 128) {
				if (dist.left == 0)
					next_block(&b, &dist);
				dist.left--;
				code = symbol(&b, &dists.all[dist_map[dist.type * 4 + (copy > 4 ? 3 : copy - 2)]]);
			}
			if (code < 4) {
				distance = last[code];
			} else if (code < 16) {
				static const int8_t near[6] = { -1, 1, -2, 2, -3, 3 };
				long d = (long)last[code >= 10] + near[(code - 4) % 6];
				if (d <= 0)
					goto done;
				distance = d;
			} else if (code < 16 + direct) {
				distance = code - 15;
			} else {
				int h = code - direct - 16, bits = 1 + (h >> (postfix + 1));
				size_t offset = ((size_t)(2 + ((h >> postfix) & 1)) << bits) - 4;
				distance = ((offset + get(&b, bits)) << postfix) + (h & ((1 << postfix) - 1)) + direct + 1;
			}
			far = at < window ? at : window;
			if (distance > far) {
				int w = word(out + at, end - at, copy, distance - far - 1);
				if (w < 0)
					goto done;
				at += w;
				continue;
			}
			if (copy > end - at)
				goto done;
			if (code != 0) {
				memmove(last + 1, last, sizeof(last[0]) * 3);
				last[0] = distance;
			}
			for (; copy > 0; copy--, at++)
				out[at] = out[at - distance];
		}
		good = !ended(&b);
	done:
		free_codes(&lit.type_code), free_codes(&lit.length_code);
		free_codes(&cmd.type_code), free_codes(&cmd.length_code);
		free_codes(&dist.type_code), free_codes(&dist.length_code);
		free_codes(&lits), free_codes(&cmds), free_codes(&dists);
		free(modes), free(lit_map), free(dist_map);
		if (!good)
			goto out;
	}
	ok = !ended(&b);
out:
	if (!ok) {
		free(out);
		return NULL;
	}
	*size = at;
	return out != NULL ? out : calloc(1, 1);
}

/* ---------- deflate with a zlib head (RFC 1950, 1951), for WOFF ---------- */

static bool inflate_to(const uint8_t *data, size_t length, uint8_t *out, size_t size)
{
	static const uint16_t length_base[29] = { 3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258 };
	static const uint8_t length_bits[29] = { 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0 };
	static const uint8_t order[19] = { 16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15 };
	struct bits b = { data, length, 2, 0, 0, 0 };
	size_t at = 0;
	bool final = false;

	if (length < 6 || (data[0] & 15) != 8 || (data[1] & 32))
		return false;
	while (!final) {
		uint8_t lengths[320] = { 0 };
		struct code lit = { .symbols = NULL }, dist = { .symbols = NULL };
		int kind, nl = 288, nd = 30, s;
		bool ok;

		final = get(&b, 1);
		kind = get(&b, 2);
		if (kind == 3 || ended(&b))
			return false;
		if (kind == 0) {
			size_t n;
			to_bytes(&b);
			if (b.n - b.at < 4)
				return false;
			n = data[b.at] | data[b.at + 1] << 8;
			b.at += 4;
			if (n > b.n - b.at || n > size - at)
				return false;
			memcpy(out + at, data + b.at, n);
			at += n;
			b.at += n;
			continue;
		}
		if (kind == 1) {
			memset(lengths, 8, 144), memset(lengths + 144, 9, 112), memset(lengths + 256, 7, 24), memset(lengths + 280, 8, 8);
			memset(lengths + 288, 5, 30);
		} else {
			uint8_t first[19] = { 0 };
			struct code helper;
			int n, i = 0;
			nl = get(&b, 5) + 257, nd = get(&b, 5) + 1, n = get(&b, 4) + 4;
			if (nl > 286 || nd > 30)
				return false;
			for (int k = 0; k < n; k++)
				first[order[k]] = get(&b, 3);
			ok = make_code(&helper, first, 19, true);
			while (ok && i < nl + nd) {
				int v, times;
				s = symbol(&b, &helper);
				if (ended(&b)) {
					ok = false;
				} else if (s < 16) {
					lengths[i++] = s;
				} else {
					v = s == 16 && i > 0 ? lengths[i - 1] : 0;
					times = s == 18 ? 11 + get(&b, 7) : 3 + get(&b, s == 16 ? 2 : 3);
					ok = times <= nl + nd - i && !(s == 16 && i == 0);
					while (ok && times-- > 0)
						lengths[i++] = v;
				}
			}
			free(helper.symbols);
			if (!ok)
				return false;
		}
		ok = make_code(&lit, lengths, nl, true) && make_code(&dist, lengths + nl, nd, true);
		while (ok) {
			s = symbol(&b, &lit);
			if (ended(&b)) {
				ok = false;
			} else if (s < 256) {
				if (at == size)
					ok = false;
				else
					out[at++] = s;
			} else if (s == 256) {
				break;
			} else if (s > 285) {
				ok = false;
			} else {
				size_t n = length_base[s - 257] + get(&b, length_bits[s - 257]), d;
				int k = symbol(&b, &dist);
				if (ended(&b))
					ok = false;
				else {
					d = k < 4 ? k + 1 : ((size_t)(2 + (k & 1)) << (k / 2 - 1)) + 1 + get(&b, k / 2 - 1);
					ok = d <= at && n <= size - at;
					for (; ok && n > 0; n--, at++)
						out[at] = out[at - d];
				}
			}
		}
		free(lit.symbols), free(dist.symbols);
		if (!ok)
			return false;
	}
	return at == size;
}

/* ---------- the tables of a font ---------- */

struct part { const uint8_t *p; size_t n; };
static unsigned u8(struct part t, size_t at) { return at < t.n ? t.p[at] : 0; }
static unsigned u16(struct part t, size_t at) { return at + 2 <= t.n ? t.p[at] << 8 | t.p[at + 1] : 0; }
static int s16(struct part t, size_t at) { return (int16_t)u16(t, at); }
static uint32_t u32(struct part t, size_t at) { return (uint32_t)u16(t, at) << 16 | u16(t, at + 2); }
static struct part cut(struct part t, size_t at, size_t n)
{
	if (at > t.n)
		return (struct part){ NULL, 0 };
	return (struct part){ t.p + at, n < t.n - at ? n : t.n - at };
}
static struct part behind(struct part t, size_t at) { return cut(t, at, t.n); }

enum { CMAP, HEAD, HHEA, HMTX, MAXP, GLYF, LOCA, GSUB, OS2, KINDS };
static const char *const names[KINDS] = { "cmap", "head", "hhea", "hmtx", "maxp", "glyf", "loca", "GSUB", "OS/2" };

struct point { int16_t x, y; uint8_t on, last; };
/* a letter of a WOFF2 file: points[at .. at + n], or n = -1: made of others, described at pieces + at */
struct unpacked { uint32_t at; int32_t n; };

struct webfont {
	uint8_t *own;		/* the memory the tables are in */
	struct part table[KINDS];
	int em, letters, widths, long_loca;
	int width_at, width_step; /* hmtx: where the first width is, how far to the next */
	struct unpacked *unpacked;
	struct point *points;
	struct part pieces;
	struct part map;	/* the cmap subtable in use */
	int map_format;
	bool symbols;		/* an old symbol font: its letters are at 0xf000 */
	struct part joins[8];	/* GSUB: subtables that make one picture of several letters */
	int join_count;
};

static bool add(void **list, size_t *room, size_t need, size_t size)
{
	void *more;
	if (need <= *room)
		return true;
	*room = need * 2 + 64;
	more = realloc(*list, *room * size);
	if (more == NULL)
		return false;
	*list = more;
	return true;
}

/* a stream inside the glyf table of WOFF2 */
struct stream { struct part t; size_t at; bool bad; };
static unsigned next8(struct stream *s)
{
	if (s->at >= s->t.n) {
		s->bad = true;
		return 0;
	}
	return s->t.p[s->at++];
}
static unsigned next16(struct stream *s) { unsigned a = next8(s); return a << 8 | next8(s); }
static unsigned next255(struct stream *s)
{
	unsigned c = next8(s);
	return c == 253 ? next16(s) : c == 255 ? next8(s) + 253 : c == 254 ? next8(s) + 506 : c;
}
static int with_sign(int flag, int v) { return flag & 1 ? v : -v; }

/* the parts a letter is made of: returns the size of the description, 0 = broken. told = has instructions */
static size_t pieces_size(struct part t, size_t at, bool *told)
{
	size_t start = at;
	unsigned flags;
	do {
		if (at + 4 > t.n)
			return 0;
		flags = u16(t, at);
		at += 4 + (flags & 1 ? 4 : 2) + (flags & 8 ? 2 : flags & 0x40 ? 4 : flags & 0x80 ? 8 : 0);
		if (flags & 0x100)
			*told = true;
	} while (flags & 0x20);
	return at <= t.n ? at - start : 0;
}

/* WOFF2 stores the outlines in another way: all numbers of one kind together, and points as differences */
static bool unpack_outlines(struct webfont *f, struct part t)
{
	struct stream s[7];
	size_t at = 36, points = 0, room = 0;
	int count = u16(t, 4);

	for (int i = 0; i < 7; i++) { /* contours, points, flags, coordinates, parts, boxes, instructions */
		size_t n = u32(t, 8 + i * 4);
		if (n > t.n || at + n > t.n)
			return false;
		s[i] = (struct stream){ cut(t, at, n), 0, false };
		at += n;
	}
	if (count < f->letters)
		f->letters = count;
	f->unpacked = calloc(f->letters + 1, sizeof(*f->unpacked));
	if (f->unpacked == NULL)
		return false;
	f->pieces = s[4].t;
	for (int g = 0; g < f->letters; g++) {
		unsigned contours = next16(&s[0]);
		int x = 0, y = 0;
		size_t first = points;

		f->unpacked[g].at = points;
		if (contours == 0xffff) {
			bool told = false;
			size_t n = pieces_size(s[4].t, s[4].at, &told);
			if (n == 0)
				return false;
			f->unpacked[g] = (struct unpacked){ s[4].at, -1 };
			s[4].at += n;
			if (told)
				next255(&s[3]);
			continue;
		}
		if (s[0].bad)
			return false;
		if (contours == 0)
			continue;
		for (unsigned c = 0; c < contours; c++) {
			unsigned n = next255(&s[1]);
			if (s[1].bad || n > s[2].t.n - s[2].at || !add((void **)&f->points, &room, points + n, sizeof(struct point)))
				return false;
			for (unsigned k = 0; k < n; k++) {
				int flag = next8(&s[2]), v = flag & 0x7f, dx, dy, a = next8(&s[3]);
				if (v < 10) {
					dx = 0, dy = with_sign(flag, ((v & 14) << 7) + a);
				} else if (v < 20) {
					dx = with_sign(flag, (((v - 10) & 14) << 7) + a), dy = 0;
				} else if (v < 84) {
					v -= 20;
					dx = with_sign(flag, 1 + (v & 0x30) + (a >> 4));
					dy = with_sign(flag >> 1, 1 + ((v & 0x0c) << 2) + (a & 15));
				} else if (v < 120) {
					int c2 = next8(&s[3]);
					v -= 84;
					dx = with_sign(flag, 1 + ((v / 12) << 8) + a);
					dy = with_sign(flag >> 1, 1 + (((v % 12) >> 2) << 8) + c2);
				} else if (v < 124) {
					int c2 = next8(&s[3]), c3 = next8(&s[3]);
					dx = with_sign(flag, (a << 4) + (c2 >> 4));
					dy = with_sign(flag >> 1, ((c2 & 15) << 8) + c3);
				} else {
					int c2 = next8(&s[3]), c3 = next8(&s[3]), c4 = next8(&s[3]);
					dx = with_sign(flag, (a << 8) + c2);
					dy = with_sign(flag >> 1, (c3 << 8) + c4);
				}
				x = (int16_t)(x + dx);
				y = (int16_t)(y + dy);
				f->points[points++] = (struct point){ x, y, !(flag >> 7), k + 1 == n };
			}
		}
		if (s[2].bad || s[3].bad)
			return false;
		next255(&s[3]); /* how many instructions; we do not run them */
		f->unpacked[g].n = points - first;
	}
	return true;
}

static uint32_t base128(struct stream *s)
{
	uint32_t v = 0;
	for (int i = 0; i < 5; i++) {
		unsigned c = next8(s);
		v = v << 7 | (c & 0x7f);
		if (!(c & 0x80))
			return v;
	}
	s->bad = true;
	return 0;
}

static bool open_woff2(struct webfont *f, struct part file, struct part *outlines)
{
	static const char known[] = "cmapheadhheahmtxmaxpnameOS/2postcvt fpgmglyflocaprepCFF VORGEBDTEBLCgasphdmxkernLTSHPCLTVDMXvheavmtxBASEGDEFGPOSGSUB"
		"EBSCJSTFMATHCBDTCBLCCOLRCPALSVG sbixacntavarbdatblocbslncvarfdscfeatfmtxfvargvarhstyjustlcarmortmorxopbdproptrakZapfSilfGlatGlocFeatSill";
	struct stream s = { file, 48, false };
	int count = u16(file, 12);
	size_t total = 0, size, packed = u32(file, 20);
	struct { int kind; size_t at, n; int way; } found[KINDS];
	int n = 0;

	if (u32(file, 4) == 0x74746366) /* several fonts in one */
		return false;
	for (int i = 0; i < count; i++) {
		unsigned flags = next8(&s);
		char tag[5] = "";
		size_t length;
		int way = flags >> 6;
		if ((flags & 63) == 63)
			for (int k = 0; k < 4; k++)
				tag[k] = next8(&s);
		else
			memcpy(tag, known + (flags & 63) * 4, 4);
		length = base128(&s);
		if (memcmp(tag, "glyf", 4) == 0 || memcmp(tag, "loca", 4) == 0) {
			if (way == 0)
				length = base128(&s);
			else if (way != 3)
				return false;
			way = way == 0;
		} else if (way != 0) {
			length = base128(&s);
		}
		if (s.bad || length > LIMIT || total > LIMIT)
			return false;
		for (int k = 0; k < KINDS && n < KINDS; k++)
			if (memcmp(tag, names[k], 4) == 0)
				found[n].kind = k, found[n].at = total, found[n].n = length, found[n++].way = way;
		total += length;
	}
	if (total > LIMIT || packed > file.n - s.at)
		return false;
	f->own = myos_brotli(file.p + s.at, packed, total, &size);
	if (f->own == NULL || size != total)
		return false;
	for (int i = 0; i < n; i++) {
		struct part t = { f->own + found[i].at, found[i].n };
		if (found[i].kind == GLYF && found[i].way) {
			*outlines = t;
			continue;
		}
		if (found[i].kind == HMTX && found[i].way)
			f->width_at = 1, f->width_step = 2;
		f->table[found[i].kind] = t;
	}
	return true;
}

static bool open_tables(struct webfont *f, struct part file, bool woff)
{
	int count = u16(file, woff ? 12 : 4), step = woff ? 20 : 16;
	size_t base = woff ? 44 : 12, total = 0, at = 0;

	for (int pass = 0; pass < 2; pass++) {
		for (int i = 0; i < count; i++) {
			size_t e = base + (size_t)i * step, from = u32(file, e + (woff ? 4 : 8)), packed, length;
			packed = u32(file, e + (woff ? 8 : 12));
			length = woff ? u32(file, e + 12) : packed;
			if (e + step > file.n)
				return false;
			for (int k = 0; k < KINDS; k++) {
				if (memcmp(file.p + e, names[k], 4) != 0)
					continue;
				if (from > file.n || packed > file.n - from || length > LIMIT)
					return false;
				if (pass == 0) {
					total += length;
					if (total > LIMIT)
						return false;
					continue;
				}
				if (length > total - at)
					return false;
				if (packed == length)
					memcpy(f->own + at, file.p + from, length);
				else if (!inflate_to(file.p + from, packed, f->own + at, length))
					return false;
				f->table[k] = (struct part){ f->own + at, length };
				at += length;
			}
		}
		if (pass == 0) {
			f->own = malloc(total + 1);
			if (f->own == NULL)
				return false;
		}
	}
	return true;
}

/* ---------- which picture belongs to a character ---------- */

static void choose_map(struct webfont *f)
{
	struct part t = f->table[CMAP];
	int count = u16(t, 2), best = 0;

	for (int i = 0; i < count; i++) {
		size_t e = 4 + (size_t)i * 8;
		int platform = u16(t, e), encoding = u16(t, e + 2), worth;
		struct part sub = behind(t, u32(t, e + 4));
		int format = u16(sub, 0);
		if (e + 8 > t.n)
			break;
		if (format != 4 && format != 12 && format != 6 && format != 0)
			continue;
		worth = format == 12 ? 5 : platform == 3 && encoding == 1 ? 4 : platform == 0 ? 3 : platform == 3 && encoding == 0 ? 2 : 1;
		if (worth > best) {
			best = worth;
			f->map = sub;
			f->map_format = format;
			f->symbols = worth == 2;
		}
	}
}

static int look_up(const struct webfont *f, uint32_t c)
{
	struct part t = f->map;
	int low = 0, high;

	switch (f->map_format) {
	case 0:
		return c < 256 && f->map.n >= 262 ? (int)u8(t, 6 + c) : 0;
	case 6:
		return c >= u16(t, 6) && c - u16(t, 6) < u16(t, 8) ? (int)u16(t, 10 + (c - u16(t, 6)) * 2) : 0;
	case 4: {
		int count = u16(t, 6) / 2;
		high = count;
		if (c > 0xffff)
			return 0;
		while (low < high) {
			int m = (low + high) / 2;
			if (u16(t, 14 + m * 2) < c)
				low = m + 1;
			else
				high = m;
		}
		if (low < count) {
			size_t start = 16 + (size_t)count * 2 + low * 2, delta = start + count * 2, range = delta + count * 2;
			unsigned first = u16(t, start), far = u16(t, range), g;
			if (c < first)
				return 0;
			if (far == 0)
				return (c + u16(t, delta)) & 0xffff;
			g = u16(t, range + far + (c - first) * 2);
			return g == 0 ? 0 : (g + u16(t, delta)) & 0xffff;
		}
		return 0;
	}
	case 12:
		high = u32(t, 12) < t.n / 12 ? u32(t, 12) : t.n / 12;
		while (low < high) {
			int m = (low + high) / 2;
			size_t e = 16 + (size_t)m * 12;
			if (c > u32(t, e + 4))
				low = m + 1;
			else if (c < u32(t, e))
				high = m;
			else
				return (u32(t, e + 8) + (c - u32(t, e))) & 0xffff;
		}
		return 0;
	}
	return 0;
}

int webfont_letter(const struct webfont *f, uint32_t c)
{
	int g = look_up(f, c);
	if (g == 0 && f->symbols && c < 256)
		g = look_up(f, 0xf000 + c);
	return g < f->letters ? g : 0;
}

/* ---------- several letters that become one picture ("menu" in an icon font, "fi") ---------- */

static void find_joins(struct webfont *f)
{
	struct part t = f->table[GSUB], features = behind(t, u16(t, 6)), lookups = behind(t, u16(t, 8));
	int count = t.n > 10 ? u16(features, 0) : 0;

	for (int i = 0; i < count && i < 500; i++) {
		size_t e = 2 + (size_t)i * 6;
		struct part feature = behind(features, u16(features, e + 4));
		if (e + 6 > features.n)
			break;
		if (memcmp(features.p + e, "liga", 4) != 0 && memcmp(features.p + e, "rlig", 4) != 0 && memcmp(features.p + e, "ccmp", 4) != 0)
			continue;
		for (int k = 0; k < (int)u16(feature, 2) && k < 50; k++) {
			unsigned number = u16(feature, 4 + k * 2);
			struct part lookup = behind(lookups, u16(lookups, 2 + number * 2));
			int kind = u16(lookup, 0);
			for (int m = 0; m < (int)u16(lookup, 4) && m < 50; m++) {
				struct part sub = behind(lookup, u16(lookup, 6 + m * 2));
				int real = kind;
				bool have = false;
				if (kind == 7) {
					real = u16(sub, 2);
					sub = behind(sub, u32(sub, 4));
				}
				for (int q = 0; q < f->join_count; q++)
					have |= f->joins[q].p == sub.p;
				if (real == 4 && sub.n > 6 && !have && f->join_count < 8)
					f->joins[f->join_count++] = sub;
			}
		}
	}
}

static int covered(struct part t, unsigned g)
{
	int low = 0, high = u16(t, 2), format = u16(t, 0);
	while (low < high) {
		int m = (low + high) / 2;
		if (format == 1) {
			unsigned v = u16(t, 4 + m * 2);
			if (v == g)
				return m;
			if (v < g) low = m + 1; else high = m;
		} else {
			size_t e = 4 + (size_t)m * 6;
			if (g > u16(t, e + 2)) low = m + 1;
			else if (g < u16(t, e)) high = m;
			else return u16(t, e + 4) + g - u16(t, e);
		}
	}
	return -1;
}

bool webfont_joins(const struct webfont *f) { return f->join_count > 0; }

int webfont_join(const struct webfont *f, const int *letters, int count, int *used)
{
	for (int j = 0; j < f->join_count; j++) {
		struct part t = f->joins[j], set;
		int at = covered(behind(t, u16(t, 2)), letters[0]);
		if (at < 0 || at >= (int)u16(t, 4))
			continue;
		set = behind(t, u16(t, 6 + at * 2));
		for (int i = 0; i < (int)u16(set, 0) && i < 2000; i++) {
			struct part one = behind(set, u16(set, 2 + i * 2));
			int n = u16(one, 2), k = 1;
			if (n < 2 || n > count)
				continue;
			while (k < n && (int)u16(one, 4 + (k - 1) * 2) == letters[k])
				k++;
			if (k == n) {
				int g = u16(one, 0);
				*used = n;
				return g < f->letters ? g : 0;
			}
		}
	}
	return 0;
}

/* ---------- opening ---------- */

struct webfont *webfont_open(const uint8_t *data, size_t length)
{
	struct part file = { data, length }, outlines = { NULL, 0 };
	struct webfont *f = calloc(1, sizeof(*f));
	uint32_t kind = u32(file, 0);
	bool ok;

	if (f == NULL)
		return NULL;
	f->width_step = 4;
	if (length < 12)
		ok = false;
	else if (kind == 0x774f4632)
		ok = open_woff2(f, file, &outlines);
	else
		ok = (kind == 0x774f4646 || kind == 0x00010000 || kind == 0x74727565) && open_tables(f, file, kind == 0x774f4646);
	f->em = u16(f->table[HEAD], 18);
	f->long_loca = u16(f->table[HEAD], 50);
	f->letters = u16(f->table[MAXP], 4);
	f->widths = u16(f->table[HHEA], 34);
	choose_map(f);
	if (ok && outlines.p != NULL)
		ok = unpack_outlines(f, outlines);
	else if (ok)
		ok = f->table[GLYF].n > 0 && f->table[LOCA].n > 0;
	if (!ok || f->em < 16 || f->em > 16384 || f->letters == 0 || f->widths == 0 || f->map.n == 0) {
		webfont_free(f);
		return NULL;
	}
	find_joins(f);
	return f;
}

void webfont_free(struct webfont *f)
{
	if (f == NULL)
		return;
	free(f->own);
	free(f->unpacked);
	free(f->points);
	free(f);
}

float webfont_width(const struct webfont *f, int letter)
{
	int i = letter < f->widths ? letter : f->widths - 1;
	return (float)u16(f->table[HMTX], f->width_at + (size_t)i * f->width_step) / f->em;
}

/* the weight the font says it has, 0 = does not say */
int webfont_weight(const struct webfont *f) { return u16(f->table[OS2], 4); }

/* ---------- outline -> picture ---------- */

struct paper { float *sum; int w, h; float x0, y0, x1, y1; bool measure; };
struct turn { float a, b, c, d, e, f; }; /* x' = a x + c y + e, y' = b x + d y + f */

/* how much of each pixel lies right of the line; adding up a row from the left gives the inside */
static void line(struct paper *p, float ax, float ay, float bx, float by)
{
	float dir = 1, step, x;

	if (p->measure) {
		if (ax < p->x0) p->x0 = ax;
		if (ax > p->x1) p->x1 = ax;
		if (ay < p->y0) p->y0 = ay;
		if (ay > p->y1) p->y1 = ay;
		if (bx < p->x0) p->x0 = bx;
		if (bx > p->x1) p->x1 = bx;
		if (by < p->y0) p->y0 = by;
		if (by > p->y1) p->y1 = by;
		return;
	}
	if (ay == by)
		return;
	if (ay > by) {
		float t = ax; ax = bx; bx = t;
		t = ay; ay = by; by = t;
		dir = -1;
	}
	step = (bx - ax) / (by - ay);
	x = ax;
	if (ay < 0)
		x -= ay * step, ay = 0;
	for (int y = (int)ay; y < p->h && y < by; y++) {
		float *row = p->sum + (size_t)y * (p->w + 2);
		float dy = (y + 1 < by ? y + 1 : by) - (y > ay ? y : ay), next = x + step * dy, d = dy * dir;
		float l = x < next ? x : next, r = x < next ? next : x;
		if (l < 0) l = 0;
		if (r < l) r = l;
		if (r > p->w) r = p->w;
		if (l > r) l = r;
		int li = (int)l, ri = (int)ceilf(r);
		if (ri <= li + 1) {
			float middle = (l + r) / 2 - li;
			row[li] += d - d * middle;
			row[li + 1] += d * middle;
		} else {
			float s = 1 / (r - l), lf = l - li, a0 = s * (1 - lf) * (1 - lf) / 2, rf = r - ri + 1, am = s * rf * rf / 2;
			row[li] += d * a0;
			if (ri == li + 2) {
				row[li + 1] += d * (1 - a0 - am);
			} else {
				float a1 = s * (1.5f - lf), a2;
				row[li + 1] += d * (a1 - a0);
				for (int i = li + 2; i < ri - 1; i++)
					row[i] += d * s;
				a2 = a1 + (ri - li - 3) * s;
				row[ri - 1] += d * (1 - a2 - am);
			}
			row[ri] += d * am;
		}
		x = next;
	}
}

static void curve(struct paper *p, float ax, float ay, float cx, float cy, float bx, float by)
{
	float dx = ax - 2 * cx + bx, dy = ay - 2 * cy + by;
	int n = 1 + (int)sqrtf(sqrtf(dx * dx + dy * dy) * 1.5f);
	float px = ax, py = ay;

	if (n > 32 || p->measure)
		n = p->measure ? 4 : 32;
	for (int i = 1; i <= n; i++) {
		float t = (float)i / n, u = 1 - t, x = u * u * ax + 2 * u * t * cx + t * t * bx, y = u * u * ay + 2 * u * t * cy + t * t * by;
		line(p, px, py, x, y);
		px = x;
		py = y;
	}
}

static void contour(struct paper *p, const struct point *q, int n, const struct turn *t)
{
	float sx, sy, px, py, cx = 0, cy = 0;
	bool open = false; /* a control point waits */
	int first = 0;
#define X(k) (t->a * q[k].x + t->c * q[k].y + t->e)
#define Y(k) (t->b * q[k].x + t->d * q[k].y + t->f)
	if (n < 2)
		return;
	if (q[0].on) {
		sx = X(0), sy = Y(0);
		first = 1;
	} else if (q[n - 1].on) {
		sx = X(n - 1), sy = Y(n - 1);
		n--;
	} else {
		sx = (X(0) + X(n - 1)) / 2, sy = (Y(0) + Y(n - 1)) / 2;
	}
	px = sx, py = sy;
	for (int i = first; i < n; i++) {
		float x = X(i), y = Y(i);
		if (q[i].on) {
			if (open)
				curve(p, px, py, cx, cy, x, y);
			else
				line(p, px, py, x, y);
			px = x, py = y;
			open = false;
		} else {
			if (open) {
				float mx = (cx + x) / 2, my = (cy + y) / 2;
				curve(p, px, py, cx, cy, mx, my);
				px = mx, py = my;
			}
			cx = x, cy = y;
			open = true;
		}
	}
	if (open)
		curve(p, px, py, cx, cy, sx, sy);
	else
		line(p, px, py, sx, sy);
#undef X
#undef Y
}

static void outline(const struct webfont *f, struct paper *p, int g, struct turn t, int depth, int *budget);

static void pieces(const struct webfont *f, struct paper *p, struct part d, struct turn t, int depth, int *budget)
{
	size_t at = 0;
	unsigned flags;
	do {
		struct turn m = { 1, 0, 0, 1, 0, 0 }, r;
		int g;
		if (at + 4 > d.n)
			return;
		flags = u16(d, at);
		g = u16(d, at + 2);
		at += 4;
		if (flags & 1) {
			if (flags & 2) m.e = s16(d, at), m.f = s16(d, at + 2);
			at += 4;
		} else {
			if (flags & 2) m.e = (int8_t)u8(d, at), m.f = (int8_t)u8(d, at + 1);
			at += 2;
		}
		if (flags & 8) {
			m.a = m.d = s16(d, at) / 16384.0f, at += 2;
		} else if (flags & 0x40) {
			m.a = s16(d, at) / 16384.0f, m.d = s16(d, at + 2) / 16384.0f, at += 4;
		} else if (flags & 0x80) {
			m.a = s16(d, at) / 16384.0f, m.b = s16(d, at + 2) / 16384.0f;
			m.c = s16(d, at + 4) / 16384.0f, m.d = s16(d, at + 6) / 16384.0f, at += 8;
		}
		r.a = t.a * m.a + t.c * m.b, r.b = t.b * m.a + t.d * m.b;
		r.c = t.a * m.c + t.c * m.d, r.d = t.b * m.c + t.d * m.d;
		r.e = t.a * m.e + t.c * m.f + t.e, r.f = t.b * m.e + t.d * m.f + t.f;
		outline(f, p, g, r, depth + 1, budget);
	} while (flags & 0x20);
}

static void outline(const struct webfont *f, struct paper *p, int g, struct turn t, int depth, int *budget)
{
	struct part d;
	size_t from, to, at;
	int contours, points, k = 0;
	struct point *q;

	if (g < 0 || g >= f->letters || depth > 6 || --*budget < 0)
		return;
	if (f->unpacked != NULL) {
		const struct unpacked *u = &f->unpacked[g];
		if (u->n < 0) {
			pieces(f, p, behind(f->pieces, u->at), t, depth, budget);
			return;
		}
		for (int i = 0, start = 0; i < u->n; i++)
			if (f->points[u->at + i].last)
				contour(p, f->points + u->at + start, i + 1 - start, &t), start = i + 1;
		return;
	}
	from = f->long_loca ? u32(f->table[LOCA], (size_t)g * 4) : u16(f->table[LOCA], (size_t)g * 2) * 2;
	to = f->long_loca ? u32(f->table[LOCA], (size_t)g * 4 + 4) : u16(f->table[LOCA], (size_t)g * 2 + 2) * 2;
	if (to <= from)
		return;
	d = cut(f->table[GLYF], from, to - from);
	contours = s16(d, 0);
	if (contours < 0) {
		pieces(f, p, behind(d, 10), t, depth, budget);
		return;
	}
	if (contours == 0 || 10 + (size_t)contours * 2 + 2 > d.n)
		return;
	points = u16(d, 10 + (contours - 1) * 2) + 1;
	at = 10 + contours * 2;
	at += 2 + u16(d, at);
	if (at >= d.n)
		return;
	q = calloc(points, sizeof(*q));
	if (q == NULL)
		return;
	/* flags (kept in .last for now), then all x, then all y */
	while (k < points && at < d.n) {
		unsigned flag = u8(d, at++), times = flag & 8 ? u8(d, at++) : 0;
		for (unsigned i = 0; i <= times && k < points; i++)
			q[k].on = flag & 1, q[k++].last = flag;
	}
	for (int axis = 0; axis < 2; axis++) {
		int v = 0, tiny = axis == 0 ? 2 : 4, same = axis == 0 ? 16 : 32;
		for (int i = 0; i < points; i++) {
			int flag = q[i].last;
			if (flag & tiny)
				v += flag & same ? (int)u8(d, at) : -(int)u8(d, at), at++;
			else if (!(flag & same))
				v += s16(d, at), at += 2;
			if (axis == 0) q[i].x = v; else q[i].y = v;
		}
	}
	for (int c = 0, start = 0; c < contours; c++) {
		int end = u16(d, 10 + c * 2);
		if (end < start || end >= points)
			break;
		contour(p, q + start, end + 1 - start, &t);
		start = end + 1;
	}
	free(q);
}

uint8_t *webfont_picture(const struct webfont *f, int letter, float px, float shift, float slant, float bold, int *x, int *y, int *w, int *h)
{
	float scale = px / f->em;
	struct paper p = { NULL, 0, 0, 1e9f, 1e9f, -1e9f, -1e9f, true };
	struct turn t = { scale, 0, slant * scale, -scale, shift, 0 };
	uint8_t *dots;
	int budget = 200, left, top, wide, high;

	*w = *h = *x = *y = 0;
	outline(f, &p, letter, t, 0, &budget);
	if (p.x1 <= p.x0 || p.y1 <= p.y0 || !(p.x0 > -2000 && p.x1 < 4000 && p.y0 > -4000 && p.y1 < 2000))
		return NULL;
	left = (int)floorf(p.x0), top = (int)floorf(p.y0);
	wide = (int)ceilf(p.x1 + bold) - left + 1, high = (int)ceilf(p.y1) - top + 1;
	p.w = wide, p.h = high;
	p.measure = false;
	p.sum = calloc((size_t)(wide + 2) * high, sizeof(float));
	dots = malloc((size_t)wide * high);
	if (p.sum == NULL || dots == NULL) {
		free(p.sum);
		free(dots);
		return NULL;
	}
	t.e -= left;
	t.f -= top;
	budget = 200;
	outline(f, &p, letter, t, 0, &budget);
	for (int j = 0; j < high; j++) {
		float *row = p.sum + (size_t)j * (wide + 2), sum = 0;
		for (int i = 0; i < wide; i++) {
			sum += row[i];
			row[i] = fabsf(sum) > 1 ? 1 : fabsf(sum);
		}
		/* bolder than the font is: every dot also covers what is right of it */
		for (int i = wide - 1; i >= 0; i--) {
			float v = row[i];
			for (int k = 1; k <= (int)bold + 1 && k <= i && bold > 0; k++) {
				float part = bold - (k - 1), o = row[i - k] * (part > 1 ? 1 : part);
				if (o > v) v = o;
			}
			dots[(size_t)j * wide + i] = (uint8_t)(v * 255 + 0.5f);
		}
	}
	free(p.sum);
	*x = left, *y = top, *w = wide, *h = high;
	return dots;
}
