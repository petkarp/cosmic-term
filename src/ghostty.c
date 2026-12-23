// Keep Ghostty's versioned C types and enum values on this side of the ABI.
#include <ghostty/vt.h>
#include <png.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    GhosttyTerminal term;
    GhosttyRenderState state;
    GhosttyRenderStateImageIterator iter;
} Graphics;

#define LIMIT (64u * 1024 * 1024)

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

extern void ct_reply(void *, const uint8_t *, size_t);

static void reply(GhosttyTerminal term, void *ctx, const uint8_t *data, size_t len) {
    (void)term;
    // The existing terminal already answers all non-graphics queries.
    if (len >= 5 && !memcmp(data, "\033_G", 3)) ct_reply(ctx, data, len);
}

void ct_free(Graphics *g) {
    if (g->iter) ghostty_render_state_image_iterator_free(g->iter);
    if (g->state) ghostty_render_state_free(g->state);
    if (g->term) ghostty_terminal_free(g->term);
    free(g);
}

Graphics *ct_new(void *ctx, uint16_t cols, uint16_t rows) {
    Graphics *g = calloc(1, sizeof(*g));
    if (!g) return NULL;
    uint64_t limit = LIMIT;
    if (ghostty_terminal_new(NULL, &g->term, cols, rows) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_USERDATA, ctx) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_WRITE_PTY, (const void *)reply) ||
        ghostty_terminal_set(g->term, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT, &limit) ||
        ghostty_render_state_new(NULL, &g->state) ||
        ghostty_render_state_image_iterator_new(NULL, &g->iter)) {
        ct_free(g);
        return NULL;
    }
    return g;
}

void ct_resize(Graphics *g, uint16_t cols, uint16_t rows, uint16_t w, uint16_t h) {
    ghostty_terminal_resize(g->term, cols, rows, w, h);
}

void ct_write(Graphics *g, const uint8_t *bytes, size_t len) {
    ghostty_terminal_vt_write(g->term, bytes, len);
}

typedef struct {
    uint64_t history;
    uint16_t x, y;
} Cursor;

Cursor ct_cursor(Graphics *g) {
    Cursor cursor = {0};
    GhosttyTerminalScrollbar bar = {0};
    ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_CURSOR_X, &cursor.x);
    ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_CURSOR_Y, &cursor.y);
    ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_SCROLLBAR, &bar);
    cursor.history = bar.total;
    return cursor;
}

bool ct_frame(Graphics *g, size_t offset) {
    GhosttyTerminalScrollbar bar = {0};
    if (ghostty_terminal_get(g->term, GHOSTTY_TERMINAL_DATA_SCROLLBAR, &bar)) return false;
    size_t bottom = bar.total > bar.len ? bar.total - bar.len : 0;
    size_t row = bottom > offset ? bottom - offset : 0;
    if (bar.offset != row) {
        GhosttyTerminalScrollViewport scroll = {
            .tag = GHOSTTY_TERMINAL_SCROLL_VIEWPORT_ROW, .value.row = row
        };
        if (ghostty_terminal_scroll_viewport(g->term, scroll)) return false;
    }
    return !ghostty_render_state_update(g->state, g->term) &&
           !ghostty_render_state_get(g->state, GHOSTTY_RENDER_STATE_DATA_IMAGE_ITERATOR, &g->iter);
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

bool ct_next(Graphics *g, Placement *p) {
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
