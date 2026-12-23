// Feed a fixed Kitty stream to Ghostty. Emit two small binary frames on stdout.
#include <ghostty/vt.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(condition) do { if (!(condition)) { \
    fprintf(stderr, "fixture failed at line %d: %s\n", __LINE__, #condition); \
    exit(1); } } while (0)
#define OK(call) CHECK((call) == GHOSTTY_SUCCESS)

static void send_bytes(GhosttyTerminal term, const char *input) {
    // Split across reads, as can happen with PTY traffic.
    while (*input)
        ghostty_terminal_vt_write(term, (const uint8_t *)input++, 1);
}

static bool supported;

static void response(GhosttyTerminal term, void *data, const uint8_t *bytes, size_t len) {
    (void)term;
    (void)data;
    const char expected[] = "\033_Gi=31;OK\033\\";
    if (len == sizeof(expected) - 1 && memcmp(bytes, expected, len) == 0)
        supported = true;
}

int main(void) {
    GhosttyTerminal term = NULL;
    GhosttyRenderState state = NULL;
    GhosttyRenderStateImageIterator iter = NULL;
    OK(ghostty_terminal_new(NULL, &term, 8, 4));
    OK(ghostty_terminal_resize(term, 8, 4, 8, 16));
    uint64_t limit = 1024 * 1024;
    OK(ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT, &limit));
    OK(ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_WRITE_PTY, (const void *)response));
    send_bytes(term, "\033_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\033\\");
    CHECK(supported);
    fprintf(stderr, "Kitty graphics query acknowledged\n");
    OK(ghostty_render_state_new(NULL, &state));
    OK(ghostty_render_state_image_iterator_new(NULL, &iter));

    const char *commands[] = {
        "\033[3;4H\033_Ga=T,f=32,i=42,s=2,v=2,c=2,r=1,q=2;/wAA/wD/AP8AAP///////w==\033\\",
        "\033[4;1H\n",
        "\033_Ga=d,d=I,i=42,q=2\033\\",
    };
    for (int step = 0; step < 3; step++) {
        send_bytes(term, commands[step]);
        OK(ghostty_render_state_update(state, term));
        OK(ghostty_render_state_get(state, GHOSTTY_RENDER_STATE_DATA_IMAGE_ITERATOR, &iter));
        if (step == 2) {
            CHECK(!ghostty_render_state_image_iterator_next(iter));
            putchar(1);
            break;
        }
        CHECK(ghostty_render_state_image_iterator_next(iter));
        int32_t col, row;
        uint32_t width, height, id;
        GhosttyRenderStateImageData keys[] = {
            GHOSTTY_RENDER_STATE_IMAGE_DATA_VIEWPORT_COL,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_VIEWPORT_ROW,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_PIXEL_WIDTH,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_PIXEL_HEIGHT,
            GHOSTTY_RENDER_STATE_IMAGE_DATA_IMAGE_ID,
        };
        void *values[] = {&col, &row, &width, &height, &id};
        OK(ghostty_render_state_image_get_multi(iter, 5, keys, values, NULL));
        CHECK(id == 42 && col == 3 && row == 2 - step && width == 16 && height == 16);
        CHECK(!ghostty_render_state_image_iterator_next(iter));
        GhosttyKittyGraphics graphics = NULL;
        OK(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &graphics));
        GhosttyKittyGraphicsImage image = ghostty_kitty_graphics_image(graphics, id);
        CHECK(image != NULL);
        GhosttyString pixels = {0};
        OK(ghostty_kitty_graphics_image_get(image, GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_PIXELS, &pixels));
        CHECK(pixels.len == 16);
        uint8_t header[] = {col, row, width, height};
        CHECK(fwrite(header, 1, sizeof(header), stdout) == sizeof(header));
        CHECK(fwrite(pixels.ptr, 1, pixels.len, stdout) == pixels.len);
    }
    ghostty_render_state_image_iterator_free(iter);
    ghostty_render_state_free(state);
    ghostty_terminal_free(term);
    return 0;
}
