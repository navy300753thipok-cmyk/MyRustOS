/*
 * This file is part of LibCSS
 * Licensed under the MIT License,
 *                http://www.opensource.org/licenses/mit-license.php
 * Copyright 2017 The NetSurf Project
 */


struct css_computed_style_i {
/*
 * Property                       Size (bits)     Size (bytes)
 * ---                            ---             ---
 * align_content                    3             
 * align_items                      3             
 * align_self                       3             
 * background_attachment            2             
 * background_color                 2               4
 * background_image                 1             sizeof(ptr)
 * background_position              1 + 10          8
 * background_repeat                3             
 * border_bottom_color              2               4
 * border_bottom_style              4             
 * border_bottom_width              3 + 5           4
 * border_collapse                  2             
 * border_left_color                2               4
 * border_left_style                4             
 * border_left_width                3 + 5           4
 * border_right_color               2               4
 * border_right_style               4             
 * border_right_width               3 + 5           4
 * border_spacing                   1 + 10          8
 * border_top_color                 2               4
 * border_top_style                 4             
 * border_top_width                 3 + 5           4
 * bottom                           2 + 5           4
 * box_sizing                       2             
 * break_after                      4             
 * break_before                     4             
 * break_inside                     4             
 * caption_side                     2             
 * clear                            3             
 * clip                             6 + 20         16
 * color                            1               4
 * column_count                     2               4
 * column_fill                      2             
 * column_gap                       2 + 5           4
 * column_rule_color                2               4
 * column_rule_style                4             
 * column_rule_width                3 + 5           4
 * column_span                      2             
 * column_width                     2 + 5           4
 * direction                        2             
 * display                          5             
 * empty_cells                      2             
 * fill_opacity                     1               4
 * flex_basis                       2 + 5           4
 * flex_direction                   3             
 * flex_grow                        1               4
 * flex_shrink                      1               4
 * flex_wrap                        2             
 * float                            2             
 * font_size                        4 + 5           4
 * font_style                       2             
 * font_variant                     2             
 * font_weight                      4             
 * height                           2 + 5           4
 * justify_content                  3             
 * left                             2 + 5           4
 * letter_spacing                   2 + 5           4
 * line_height                      2 + 5           4
 * list_style_image                 1             sizeof(ptr)
 * list_style_position              2             
 * list_style_type                  6             
 * margin_bottom                    2 + 5           4
 * margin_left                      2 + 5           4
 * margin_right                     2 + 5           4
 * margin_top                       2 + 5           4
 * max_height                       2 + 5           4
 * max_width                        2 + 5           4
 * min_height                       2 + 5           4
 * min_width                        2 + 5           4
 * myos_box_shadow                  1             sizeof(ptr)
 * myos_corner_radius               1             sizeof(ptr)
 * myos_gradient                    1             sizeof(ptr)
 * myos_grid_areas                  1             sizeof(ptr)
 * myos_grid_auto                   1             sizeof(ptr)
 * myos_grid_column                 1             sizeof(ptr)
 * myos_grid_columns                1             sizeof(ptr)
 * myos_grid_row                    1             sizeof(ptr)
 * myos_grid_rows                   1             sizeof(ptr)
 * myos_justify_items               1             sizeof(ptr)
 * myos_justify_self                1             sizeof(ptr)
 * myos_object_fit                  1             sizeof(ptr)
 * myos_pointer                     1             sizeof(ptr)
 * myos_row_gap                     1             sizeof(ptr)
 * myos_shape_ratio                 1             sizeof(ptr)
 * myos_text_overflow               1             sizeof(ptr)
 * opacity                          1               4
 * order                            1               4
 * orphans                          1               4
 * outline_color                    2               4
 * outline_style                    4             
 * outline_width                    3 + 5           4
 * overflow_x                       3             
 * overflow_y                       3             
 * padding_bottom                   1 + 5           4
 * padding_left                     1 + 5           4
 * padding_right                    1 + 5           4
 * padding_top                      1 + 5           4
 * page_break_after                 3             
 * page_break_before                3             
 * page_break_inside                2             
 * position                         3             
 * right                            2 + 5           4
 * stroke_opacity                   1               4
 * table_layout                     2             
 * text_align                       4             
 * text_decoration                  5             
 * text_indent                      1 + 5           4
 * text_transform                   3             
 * top                              2 + 5           4
 * unicode_bidi                     2             
 * vertical_align                   4 + 5           4
 * visibility                       2             
 * white_space                      3             
 * widows                           1               4
 * width                            2 + 5           4
 * word_spacing                     2 + 5           4
 * writing_mode                     2             
 * z_index                          2               4
 * 
 * Encode content as an array of content items, terminated with a blank entry.
 * 
 * content                          2             sizeof(ptr)
 * 
 * Encode counter_increment as an array of name, value pairs, terminated with a
 * blank entry.
 * 
 * counter_increment                1             sizeof(ptr)
 * 
 * Encode counter_reset as an array of name, value pairs, terminated with a
 * blank entry.
 * 
 * counter_reset                    1             sizeof(ptr)
 * 
 * Encode cursor uri(s) as an array of string objects, terminated with a blank
 * entry
 * 
 * cursor                           5             sizeof(ptr)
 * 
 * Encode font family as an array of string objects, terminated with a blank
 * entry.
 * 
 * font_family                      3             sizeof(ptr)
 * 
 * Encode quotes as an array of string objects, terminated with a blank entry.
 * 
 * quotes                           1             sizeof(ptr)
 * 
 * ---                            ---             ---
 *                                480 bits        236 + 24sizeof(ptr) bytes
 *                                ===================
 *                                296 + 24sizeof(ptr) bytes
 * 
 * Bit allocations:
 * 
 * 0  bbbbbbbboooooooorrrrrrrrdddddddd
 * border_top_width; border_right_width; border_left_width; border_bottom_width
 * 
 * 1  fffffffffooooooooccccccccwwwwwww
 * font_size; outline_width; column_rule_width; word_spacing
 * 
 * 2  cccccccccccccccccccccccccctttttt
 * clip; text_indent
 * 
 * 3  cccccccooooooobbbbbbbppppppttttt
 * column_width; column_gap; bottom; padding_top; text_decoration
 * 
 * 4  wwwwwwwtttttttrrrrrrrmmmmmmmeeee
 * width; top; right; min_width; text_align
 * 
 * 5  mmmmmmmaaaaaaaxxxxxxxrrrrrrroooo
 * min_height; max_width; max_height; margin_top; outline_style
 * 
 * 6  mmmmmmmaaaaaaarrrrrrrlllllllffff
 * margin_right; margin_left; margin_bottom; line_height; font_weight
 * 
 * 7  llllllleeeeeeehhhhhhhfffffffcccc
 * letter_spacing; left; height; flex_basis; column_rule_style
 * 
 * 8  ppppppaaaaaaddddddlllllliiiiiwww
 * padding_right; padding_left; padding_bottom; list_style_type; display;
 * white_space
 * 
 * 9  cccccbbbbrrrreeeeooooddddllllttt
 * cursor; break_inside; break_before; break_after; border_top_style;
 * border_right_style; border_left_style; text_transform
 * 
 * 10 bbbaaallliiizzwwvvuuttppoossffnn
 * background_repeat; align_self; align_items; align_content; z_index;
 * writing_mode; visibility; unicode_bidi; table_layout; page_break_inside;
 * outline_color; list_style_position; font_variant; font_style
 * 
 * 11 fflleeddccoouummnnaabbrriittppBB
 * float; flex_wrap; empty_cells; direction; content; column_span;
 * column_rule_color; column_fill; column_count; caption_side; box_sizing;
 * border_top_color; border_right_color; border_left_color; border_collapse;
 * border_bottom_color
 * 
 * 12 bbbbbbbbbbbaaaaaaaaaaavvvvvvvvvw
 * border_spacing; background_position; vertical_align; widows
 * 
 * 13 bbbbpppaaagggooovvvjjjffflllcccs
 * border_bottom_style; position; page_break_before; page_break_after;
 * overflow_y; overflow_x; justify_content; font_family; flex_direction; clear;
 * stroke_opacity
 * 
 * 14 bbaaqorpmysijutgdclMenYxLfwFCORk
 * background_color; background_attachment; quotes; orphans; order; opacity;
 * myos_text_overflow; myos_shape_ratio; myos_row_gap; myos_pointer;
 * myos_object_fit; myos_justify_self; myos_justify_items; myos_grid_rows;
 * myos_grid_row; myos_grid_columns; myos_grid_column; myos_grid_auto;
 * myos_grid_areas; myos_gradient; myos_corner_radius; myos_box_shadow;
 * list_style_image; flex_shrink; flex_grow; fill_opacity; counter_reset;
 * counter_increment; color; background_image
 */
	uint32_t bits[15];
	
	css_color background_color;
	lwc_string *background_image;
	css_fixed background_position_a;
	css_fixed background_position_b;
	css_color border_bottom_color;
	css_fixed border_bottom_width;
	css_color border_left_color;
	css_fixed border_left_width;
	css_color border_right_color;
	css_fixed border_right_width;
	css_fixed border_spacing_a;
	css_fixed border_spacing_b;
	css_color border_top_color;
	css_fixed border_top_width;
	css_fixed bottom;
	css_fixed clip_a;
	css_fixed clip_b;
	css_fixed clip_c;
	css_fixed clip_d;
	css_color color;
	int32_t column_count;
	css_fixed column_gap;
	css_color column_rule_color;
	css_fixed column_rule_width;
	css_fixed column_width;
	css_fixed fill_opacity;
	css_fixed flex_basis;
	css_fixed flex_grow;
	css_fixed flex_shrink;
	css_fixed font_size;
	css_fixed height;
	css_fixed left;
	css_fixed letter_spacing;
	css_fixed line_height;
	lwc_string *list_style_image;
	css_fixed margin_bottom;
	css_fixed margin_left;
	css_fixed margin_right;
	css_fixed margin_top;
	css_fixed max_height;
	css_fixed max_width;
	css_fixed min_height;
	css_fixed min_width;
	lwc_string *myos_box_shadow;
	lwc_string *myos_corner_radius;
	lwc_string *myos_gradient;
	lwc_string *myos_grid_areas;
	lwc_string *myos_grid_auto;
	lwc_string *myos_grid_column;
	lwc_string *myos_grid_columns;
	lwc_string *myos_grid_row;
	lwc_string *myos_grid_rows;
	lwc_string *myos_justify_items;
	lwc_string *myos_justify_self;
	lwc_string *myos_object_fit;
	lwc_string *myos_pointer;
	lwc_string *myos_row_gap;
	lwc_string *myos_shape_ratio;
	lwc_string *myos_text_overflow;
	css_fixed opacity;
	int32_t order;
	int32_t orphans;
	css_color outline_color;
	css_fixed outline_width;
	css_fixed padding_bottom;
	css_fixed padding_left;
	css_fixed padding_right;
	css_fixed padding_top;
	css_fixed right;
	css_fixed stroke_opacity;
	css_fixed text_indent;
	css_fixed top;
	css_fixed vertical_align;
	int32_t widows;
	css_fixed width;
	css_fixed word_spacing;
	int32_t z_index;
};

struct css_computed_style {
	struct css_computed_style_i i;
	
	css_computed_content_item *content;
	css_computed_counter *counter_increment;
	css_computed_counter *counter_reset;
	lwc_string **cursor;
	lwc_string **font_family;
	lwc_string **quotes;
	
	struct css_computed_style *next;
	uint32_t count;
	uint32_t bin;
};
