// Keep Ghostty's versioned C types and enum values on this side of the ABI.
#include <ghostty/vt.h>
#include <png.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    GhosttyTerminal term;
    GhosttySizeReportSize size;
    void *events;
    GhosttyKeyEncoder encoder;
    GhosttyKeyEvent key;
    GhosttyRenderState state;
    GhosttyRenderStateRowIterator rows;
    GhosttyRenderStateImageIterator iter;
} Session;

#define LIMIT (64u * 1024 * 1024)
#define HISTORY_BYTES (256u * 1024 * 1024)

static bool decode_png(void *ctx, const GhosttyAllocator *allocator,
                       const uint8_t *bytes, size_t len, GhosttySysImage *out) {
    (void)ctx;
    png_image png = {.version = PNG_IMAGE_VERSION};
    if (!png_image_begin_read_from_memory(&png, bytes, len)) return false;
    png.format = PNG_FORMAT_RGBA;
    bool ok = false;
    if (png.width <= 8192 && png.height <= 8192 && PNG_IMAGE_SIZE(png) <= LIMIT) {
        size_t size = PNG_IMAGE_SIZE(png);
        uint8_t *pixels = ghostty_alloc(allocator, size);
        if (pixels && png_image_finish_read(&png, NULL, pixels, 0, NULL)) {
            *out = (GhosttySysImage){png.width, png.height, pixels, size};
            ok = true;
        } else if (pixels) {
            ghostty_free(allocator, pixels, size);
        }
    }
    png_image_free(&png);
    return ok;
}

bool ct_init(void) {
    return ghostty_sys_set(GHOSTTY_SYS_OPT_DECODE_PNG, (const void *)decode_png) == GHOSTTY_SUCCESS;
}

extern void ct_event(void *, unsigned, const uint8_t *, size_t);

static void reply(GhosttyTerminal term, void *ctx, const uint8_t *data, size_t len) {
    (void)term;
    ct_event(((Session *)ctx)->events, 0, data, len);
}

static void title(GhosttyTerminal term, void *ctx) {
    GhosttyString text = {0};
    if (!ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_TITLE, &text))
        ct_event(((Session *)ctx)->events, 1, text.ptr, text.len);
}

static void bell(GhosttyTerminal term, void *ctx) {
    (void)term;
    ct_event(((Session *)ctx)->events, 2, NULL, 0);
}

static void clipboard(GhosttyTerminal term, void *ctx, const GhosttyClipboardWrite *request) {
    (void)term;
    GhosttyClipboardWriteReply response = GHOSTTY_INIT_SIZED(GhosttyClipboardWriteReply);
    response.result = GHOSTTY_CLIPBOARD_WRITE_RESULT_UNSUPPORTED;
    if (request->location == GHOSTTY_CLIPBOARD_LOCATION_STANDARD) {
        if (!request->contents_len) {
            ct_event(((Session *)ctx)->events, 3, NULL, 0);
            response.result = GHOSTTY_CLIPBOARD_WRITE_RESULT_SUCCESS;
        }
        for (size_t i = 0; i < request->contents_len; i++) {
            GhosttyClipboardContent c = request->contents[i];
            if (c.mime.len >= 10 && !memcmp(c.mime.ptr, "text/plain", 10)) {
                ct_event(((Session *)ctx)->events, 3, c.data.ptr, c.data.len);
                response.result = GHOSTTY_CLIPBOARD_WRITE_RESULT_SUCCESS;
                break;
            }
        }
    }
    request->reply(request, &response);
}

static bool dimensions(GhosttyTerminal term, void *ctx, GhosttySizeReportSize *out) {
    (void)term;
    *out = ((Session *)ctx)->size;
    return true;
}

static bool attributes(GhosttyTerminal term, void *ctx, GhosttyDeviceAttributes *out) {
    (void)term;
    (void)ctx;
    *out = (GhosttyDeviceAttributes){
        .primary = {.conformance_level = 62, .features = {22}, .num_features = 1},
        .secondary = {.device_type = 1, .firmware_version = 112},
    };
    return true;
}

void ct_free(Session *g) {
    if (g->key) ghostty_key_event_free(g->key);
    if (g->encoder) ghostty_key_encoder_free(g->encoder);
    if (g->rows) ghostty_render_state_row_iterator_free(g->rows);
    if (g->iter) ghostty_render_state_image_iterator_free(g->iter);
    if (g->state) ghostty_render_state_free(g->state);
    if (g->term) ghostty_terminal_free(g->term);
    free(g);
}

Session *ct_new(void *ctx, uint16_t cols, uint16_t rows, size_t history) {
    Session *g = calloc(1, sizeof(*g));
    if (!g) return NULL;
    g->events = ctx;
    uint64_t limit = LIMIT;
    size_t bytes = HISTORY_BYTES;
    if (ghostty_terminal_new(NULL, &g->term, cols, rows) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_USERDATA, g) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &bytes) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES, &history) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_TITLE_CHANGED, (const void *)title) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_BELL, (const void *)bell) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_CLIPBOARD_WRITE, (const void *)clipboard) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_SIZE, (const void *)dimensions) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_DEVICE_ATTRIBUTES, (const void *)attributes) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_WRITE_PTY, (const void *)reply) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT, &limit) ||
        ghostty_key_encoder_new(NULL, &g->encoder) ||
        ghostty_key_event_new(NULL, &g->key) ||
        ghostty_render_state_new(NULL, &g->state) ||
        ghostty_render_state_row_iterator_new(NULL, &g->rows) ||
        ghostty_render_state_image_iterator_new(NULL, &g->iter)) {
        ct_free(g);
        return NULL;
    }
    return g;
}

bool ct_resize(Session *g, uint16_t cols, uint16_t rows, uint16_t w, uint16_t h) {
    if (ghostty_terminal_resize(g->term, cols, rows, w, h)) return false;
    g->size = (GhosttySizeReportSize){rows, cols, w, h};
    return true;
}

void ct_write(Session *g, const uint8_t *bytes, size_t len) {
    ghostty_terminal_vt_write(g->term, bytes, len);
}

bool ct_kitty_keyboard(Session *g) {
    GhosttyKittyKeyFlags flags = 0;
    return !ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_KITTY_KEYBOARD_FLAGS, &flags)
        && flags != GHOSTTY_KITTY_KEY_DISABLED;
}

// Matching KeyInput in keyboard.rs. Text is borrowed only during encoding.
typedef struct {
    const uint8_t *text;
    size_t len;
    uint32_t key, action, unshifted;
    uint16_t mods, consumed;
} KeyInput;

size_t ct_encode_key(Session *g, const KeyInput *input, uint8_t *buf, size_t capacity) {
    GhosttyKeyEvent key = g->key;
    if (ghostty_key_encoder_set_from_terminal(g->encoder, g->term) ||
        ghostty_key_event_set_action(key, (GhosttyKeyAction)input->action) ||
        ghostty_key_event_set_key(key, (GhosttyKey)input->key) ||
        ghostty_key_event_set_mods(key, input->mods) ||
        ghostty_key_event_set_consumed_mods(key, input->consumed) ||
        ghostty_key_event_set_unshifted_codepoint(key, input->unshifted) ||
        ghostty_key_event_set_utf8(key, (GhosttyString){.ptr=input->text, .len=input->len}))
        return SIZE_MAX;
    size_t len = 0;
    GhosttyResult result = ghostty_key_encoder_encode(g->encoder, key, buf, capacity, &len);
    ghostty_key_event_set_utf8(key, (GhosttyString){0});
    return result == GHOSTTY_SUCCESS || result == GHOSTTY_OUT_OF_SPACE ? len : SIZE_MAX;
}

bool ct_mode(Session *g, uint16_t number) {
    GhosttyTerminalModeConfig mode = {.mode = ghostty_mode_new(number, false)};
    return !ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_MODE, &mode) && mode.value;
}

bool ct_alternate(Session *g) {
    GhosttyTerminalScreen screen;
    return !ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN, &screen) &&
           screen == GHOSTTY_TERMINAL_SCREEN_ALTERNATE;
}

void ct_bar(Session *g, uint64_t *history, uint64_t *offset) {
    GhosttyTerminalScrollbar bar = {0};
    ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_SCROLLBAR, &bar);
    *history = bar.total > bar.len ? bar.total - bar.len : 0;
    *offset = *history > bar.offset ? *history - bar.offset : 0;
}

void ct_scroll(Session *g, size_t row) {
    GhosttyTerminalScrollViewport scroll = {
        .tag = GHOSTTY_TERMINAL_SCROLL_VIEWPORT_ROW, .value.row = row
    };
    ghostty_terminal_scroll_viewport(g->term, scroll);
}

void ct_clear_history(Session *g) {
    // A line limit only prunes whole pages. Disabling storage clears even
    // history that shares a page with the active screen.
    size_t zero = 0, bytes = HISTORY_BYTES;
    ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &zero);
    ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &bytes);
}

void ct_colors(Session *g, const GhosttyColorRgb *colors) {
    ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_COLOR_PALETTE, colors);
    ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND, colors+256);
    ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND, colors+257);
}

bool ct_cursor_color(Session *g, GhosttyColorRgb *color) {
    return !ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_COLOR_CURSOR, color);
}

// Caller provides a zeroed byte per viewport row. No overscan is enabled.
bool ct_dirty_rows(Session *g, uint8_t *dirty, size_t count) {
    if (count != g->size.rows ||
        ghostty_render_state_get(g->state, GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR, &g->rows))
        return false;
    uint16_t y;
    while (ghostty_render_state_row_iterator_next_dirty(g->rows, &y)) {
        if (y >= count) return false;
        dirty[y] = 1;
    }
    return true;
}

bool ct_clean(Session *g) {
    return !ghostty_render_state_clean(g->state);
}

bool ct_frame(Session *g, uint16_t *x, uint16_t *y, unsigned *style) {
    GhosttyCursorStyle cursor = GHOSTTY_CURSOR_STYLE_BLOCK;
    bool visible = false;
    if (ghostty_render_state_update(g->state, g->term)) return false;
    ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_CURSOR_X, x);
    ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_CURSOR_Y, y);
    ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_CURSOR_VISIBLE, &visible);
    ghostty_render_state_get(g->state, GHOSTTY_RENDER_STATE_DATA_CURSOR_VISUAL_STYLE, &cursor);
    *style = visible ? (unsigned)cursor : 4;
    return !ghostty_render_state_get(g->state, GHOSTTY_RENDER_STATE_DATA_IMAGE_ITERATOR, &g->iter);
}

typedef struct {
    uint32_t codepoint;
    GhosttyStyle style;
    uint8_t width, extras;
} GridCell;

_Static_assert(sizeof(GhosttyStyle) == 16, "Unexpected Ghostty style ABI");
_Static_assert(sizeof(GridCell) == 24, "Unexpected grid cell ABI");

static bool grid_ref(Session *g, uint32_t row, uint16_t col, GhosttyGridRef *ref) {
    GhosttyPoint point = {.tag = GHOSTTY_POINT_TAG_SCREEN, .value.coordinate = { .x = col, .y = row }};
    return !ghostty_terminal_grid_ref(g->term, point, ref);
}

// The page reference remains valid while the caller owns the session lock.
bool ct_row(Session *g, uint32_t row, GridCell *cells, size_t cols, bool *wrap) {
    GhosttyGridRef ref;
    if (cols != g->size.columns || !grid_ref(g, row, 0, &ref)) return false;
    GhosttyRow line;
    if (ghostty_grid_ref_row(&ref, &line)) return false;
    ghostty_row_get(line, GHOSTTY_ROW_DATA_WRAP, wrap);
    memset(cells, 0, cols * sizeof(*cells));
    for (size_t i = 0; i < cols; i++) {
        ref.x = i;
        GhosttyCell cell;
        if (ghostty_grid_ref_cell(&ref, &cell)) return false;
        GhosttyCellContentTag tag;
        GhosttyCellWide wide;
        bool styled, link;
        GridCell *c = &cells[i];
        if (ghostty_cell_get_multi(cell, 5, (GhosttyCellData[]){
            GHOSTTY_CELL_DATA_CODEPOINT, GHOSTTY_CELL_DATA_CONTENT_TAG,
            GHOSTTY_CELL_DATA_WIDE, GHOSTTY_CELL_DATA_HAS_STYLING, GHOSTTY_CELL_DATA_HAS_HYPERLINK},
            (void *[]){&c->codepoint, &tag, &wide, &styled, &link}, NULL)) return false;
        c->width = wide;
        c->extras = (tag == GHOSTTY_CELL_CONTENT_CODEPOINT_GRAPHEME) | (link << 1);
        if (styled) ghostty_grid_ref_style(&ref, &c->style);
        if (tag == GHOSTTY_CELL_CONTENT_BG_COLOR_PALETTE) {
            c->style.bg_color.tag = GHOSTTY_STYLE_COLOR_PALETTE;
            ghostty_cell_get(cell, GHOSTTY_CELL_DATA_COLOR_PALETTE, &c->style.bg_color.value.palette);
        } else if (tag == GHOSTTY_CELL_CONTENT_BG_COLOR_RGB) {
            c->style.bg_color.tag = GHOSTTY_STYLE_COLOR_RGB;
            ghostty_cell_get(cell, GHOSTTY_CELL_DATA_COLOR_RGB, &c->style.bg_color.value.rgb);
        }
    }
    return true;
}

size_t ct_uri(Session *g, uint32_t row, uint16_t col, uint8_t *buf, size_t len) {
    GhosttyGridRef ref;
    size_t written = 0;
    if (!grid_ref(g, row, col, &ref)) return 0;
    ghostty_grid_ref_hyperlink_uri(&ref, buf, len, &written);
    return written;
}

size_t ct_graphemes(Session *g, uint32_t row, uint16_t col, uint32_t *buf, size_t len) {
    GhosttyGridRef ref;
    size_t written = 0;
    if (!grid_ref(g, row, col, &ref)) return 0;
    ghostty_grid_ref_graphemes(&ref, buf, len, &written);
    return written;
}

// Pointers returned here are borrowed until the next Ghostty operation.
typedef struct {
    const uint8_t *pixels;
    size_t len;
    uint64_t generation;
    uint32_t id, width, height, channels, layer;
    int32_t col, row;
    uint32_t dx, dy, w, h, sx, sy, sw, sh;
} Placement;

bool ct_next(Session *g, Placement *p) {
    while (ghostty_render_state_image_iterator_next(g->iter)) {
        GhosttyImageLayer layer;
        const GhosttyRenderStateImageData keys[] = {
            GHOSTTY_RENDER_STATE_IMAGE_DATA_IMAGE_ID,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_IMAGE_GENERATION,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_LAYER,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_VIEWPORT_COL,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_VIEWPORT_ROW,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_CELL_OFFSET_X,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_CELL_OFFSET_Y,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_PIXEL_WIDTH,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_PIXEL_HEIGHT,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_SOURCE_X,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_SOURCE_Y,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_SOURCE_WIDTH,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_SOURCE_HEIGHT,
        };
        void *values[] = {&p->id, &p->generation, &layer, &p->col, &p->row,
                          &p->dx, &p->dy, &p->w, &p->h, &p->sx, &p->sy, &p->sw, &p->sh};
        if (ghostty_render_state_image_get_multi(g->iter, sizeof(keys)/sizeof(*keys), keys, values, NULL)) continue;
        p->layer = layer;
        GhosttyKittyGraphics storage = NULL;
        if (ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &storage) || !storage) continue;
        GhosttyKittyGraphicsImage image = ghostty_kitty_graphics_image(storage, p->id);
        if (!image) continue;
        GhosttyString bytes;
        GhosttyKittyImageFormat format;
        if (ghostty_kitty_graphics_image_get_multi(image, 4,
                (GhosttyKittyGraphicsImageData[]){
                    GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_WIDTH,
                    GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_HEIGHT,
                    GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_FORMAT,
                    GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_PIXELS},
                (void *[]){&p->width, &p->height, &format, &bytes}, NULL)) continue;
        if (format == GHOSTTY_KITTY_IMAGE_FORMAT_RGB) p->channels = 3;
        else if (format == GHOSTTY_KITTY_IMAGE_FORMAT_RGBA) p->channels = 4;
        else continue;
        p->pixels = bytes.ptr;
        p->len = bytes.len;
        return true;
    }
    return false;
}
