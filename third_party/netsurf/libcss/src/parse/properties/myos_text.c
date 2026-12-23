/* My Rust OS: properties whose value is one string.
 *
 * The browser rewrites modern CSS (netsurf: myos/css_myos.c) before LibCSS reads it. What LibCSS has no
 * property for (grid, corners ...) arrives as -myos-NAME: "text", goes through the cascade like any other
 * property, and is read by the layout code with css_computed_myos_text().
 */

#include "bytecode/bytecode.h"
#include "bytecode/opcodes.h"
#include "parse/properties/properties.h"
#include "parse/properties/utils.h"

static css_error parse(css_language *c, const parserutils_vector *vector, int32_t *ctx, css_style *result,
		enum css_properties_e op)
{
	int32_t orig_ctx = *ctx;
	const css_token *token = parserutils_vector_iterate(vector, ctx);
	css_error error = CSS_INVALID;
	bool match = false;
	uint32_t number;

	if (token != NULL && token->type == CSS_TOKEN_STRING) {
		error = css__stylesheet_string_add(c->sheet, lwc_string_ref(token->idata), &number);
		if (error == CSS_OK)
			error = css__stylesheet_style_appendOPV(result, op, 0, MYOS_TEXT_SET);
		if (error == CSS_OK)
			error = css__stylesheet_style_append(result, number);
	} else if (token != NULL && token->type == CSS_TOKEN_IDENT) {
		if (lwc_string_caseless_isequal(token->idata, c->strings[INHERIT], &match) == lwc_error_ok && match)
			error = css_stylesheet_style_inherit(result, op);
		else
			error = css__stylesheet_style_appendOPV(result, op, 0, MYOS_TEXT_NONE);
	}
	if (error != CSS_OK)
		*ctx = orig_ctx;
	return error;
}

#define TEXT_PROPERTY(name, op) \
css_error css__parse_##name(css_language *c, const parserutils_vector *vector, int32_t *ctx, css_style *result) \
{ \
	return parse(c, vector, ctx, result, op); \
}

TEXT_PROPERTY(myos_grid_columns, CSS_PROP_MYOS_GRID_COLUMNS)
TEXT_PROPERTY(myos_grid_rows, CSS_PROP_MYOS_GRID_ROWS)
TEXT_PROPERTY(myos_grid_areas, CSS_PROP_MYOS_GRID_AREAS)
TEXT_PROPERTY(myos_grid_auto, CSS_PROP_MYOS_GRID_AUTO)
TEXT_PROPERTY(myos_grid_column, CSS_PROP_MYOS_GRID_COLUMN)
TEXT_PROPERTY(myos_grid_row, CSS_PROP_MYOS_GRID_ROW)
TEXT_PROPERTY(myos_row_gap, CSS_PROP_MYOS_ROW_GAP)
TEXT_PROPERTY(myos_justify_items, CSS_PROP_MYOS_JUSTIFY_ITEMS)
TEXT_PROPERTY(myos_justify_self, CSS_PROP_MYOS_JUSTIFY_SELF)
TEXT_PROPERTY(myos_corner_radius, CSS_PROP_MYOS_CORNER_RADIUS)
TEXT_PROPERTY(myos_shape_ratio, CSS_PROP_MYOS_SHAPE_RATIO)
TEXT_PROPERTY(myos_object_fit, CSS_PROP_MYOS_OBJECT_FIT)
TEXT_PROPERTY(myos_box_shadow, CSS_PROP_MYOS_BOX_SHADOW)
TEXT_PROPERTY(myos_gradient, CSS_PROP_MYOS_GRADIENT)
TEXT_PROPERTY(myos_text_overflow, CSS_PROP_MYOS_TEXT_OVERFLOW)
TEXT_PROPERTY(myos_pointer, CSS_PROP_MYOS_POINTER)
