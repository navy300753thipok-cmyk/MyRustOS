/* My Rust OS: the cascade of the properties in parse/properties/myos_text.c (none of them is inherited) */

#include "bytecode/bytecode.h"
#include "bytecode/opcodes.h"
#include "select/propset.h"
#include "select/propget.h"
#include "utils/utils.h"

#include "select/properties/properties.h"
#include "select/properties/helpers.h"

#define TEXT_PROPERTY(name) \
css_error css__cascade_##name(uint32_t opv, css_style *style, css_select_state *state) \
{ \
	return css__cascade_uri_none(opv, style, state, set_##name); \
} \
css_error css__set_##name##_from_hint(const css_hint *hint, css_computed_style *style) \
{ \
	css_error error = set_##name(style, hint->status, hint->data.string); \
	if (hint->data.string != NULL) \
		lwc_string_unref(hint->data.string); \
	return error; \
} \
css_error css__initial_##name(css_select_state *state) \
{ \
	return set_##name(state->computed, CSS_MYOS_TEXT_NONE, NULL); \
} \
css_error css__copy_##name(const css_computed_style *from, css_computed_style *to) \
{ \
	lwc_string *text; \
	uint8_t type = get_##name(from, &text); \
	return from == to ? CSS_OK : set_##name(to, type, text); \
} \
css_error css__compose_##name(const css_computed_style *parent, const css_computed_style *child, \
		css_computed_style *result) \
{ \
	lwc_string *text; \
	uint8_t type = get_##name(child, &text); \
	return css__copy_##name(type == CSS_MYOS_TEXT_INHERIT ? parent : child, result); \
}

TEXT_PROPERTY(myos_grid_columns)
TEXT_PROPERTY(myos_grid_rows)
TEXT_PROPERTY(myos_grid_areas)
TEXT_PROPERTY(myos_grid_auto)
TEXT_PROPERTY(myos_grid_column)
TEXT_PROPERTY(myos_grid_row)
TEXT_PROPERTY(myos_row_gap)
TEXT_PROPERTY(myos_justify_items)
TEXT_PROPERTY(myos_justify_self)
TEXT_PROPERTY(myos_corner_radius)
TEXT_PROPERTY(myos_shape_ratio)
TEXT_PROPERTY(myos_object_fit)
TEXT_PROPERTY(myos_box_shadow)
TEXT_PROPERTY(myos_gradient)
TEXT_PROPERTY(myos_text_overflow)
TEXT_PROPERTY(myos_pointer)
