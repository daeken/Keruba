// SPDX-License-Identifier: MIT
#include <assert.h>
#include <stdio.h>
#include "controls.h"

static void button(struct tide_controls *c, bool pressed, int x, int y, uint32_t code)
{
    tide_input(c, &(struct window_input){.type = WINDOW_BUTTON, .code = code, .pressed = pressed,
                                        .width = 1920, .height = 1080, .x = x, .y = y});
}

static void key(struct tide_controls *c, uint32_t code)
{
    tide_input(c, &(struct window_input){.type = WINDOW_KEY, .code = code, .pressed = true});
}

static void scroll(struct tide_controls *c, double distance)
{
    tide_input(c, &(struct window_input){.type = WINDOW_SCROLL, .scroll = distance});
}

int main(void)
{
    struct tide_controls c = {.zoom = 100};
    assert(tide_running(&c));
    button(&c, true, 480, 540, BTN_LEFT);
    assert(!tide_running(&c) && c.dragging);
    /* A single final position and many coalesced motion events agree. */
    struct tide_controls other = c;
    for (int i = 0; i < 480; ++i)
        tide_input(&c, &(struct window_input){.type = WINDOW_MOVE, .width = 1920, .height = 1080,
                                             .x = 480 + i, .y = 540 - i / 2});
    button(&c, false, 960, 270, BTN_LEFT);
    button(&other, false, 960, 270, BTN_LEFT);
    assert(c.yaw == 1571 && c.pitch == -786 && tide_running(&c));
    assert(c.yaw == other.yaw && c.pitch == other.pitch);
    key(&c, KEY_SPACE);
    assert(!tide_running(&c) && c.paused);
    button(&c, true, 960, 540, BTN_LEFT);
    button(&c, false, 2200, -10, BTN_LEFT);
    assert(c.yaw == -1571 && c.pitch == -1571 && !tide_running(&c));
    scroll(&c, -8.);
    assert(c.zoom == 100);
    scroll(&c, -7.);
    assert(c.zoom == 110);
    scroll(&c, -1500.);
    assert(c.zoom == 180);
    scroll(&c, 1500.);
    assert(c.zoom == 70);
    button(&c, true, 0, 0, BTN_RIGHT);
    assert(!c.yaw && !c.pitch && c.zoom == 100 && c.paused && c.resets == 1);
    button(&c, true, 0, 0, BTN_LEFT);
    tide_input(&c, &(struct window_input){.type = WINDOW_LEAVE});
    assert(!c.dragging && c.paused);
    button(&c, true, 0, 0, BTN_MIDDLE);
    assert(tide_running(&c) && c.toggles == 2);
    uint32_t rev = c.revision;
    tide_input(&c, &(struct window_input){.type = WINDOW_RESIZE});
    assert(c.revision == rev + 1);
    tide_input(&c, &(struct window_input){.type = WINDOW_BUTTON, .pressed = true, .code = BTN_LEFT});
    assert(!c.dragging);
    for (int i = 0; i < 12; i++) key(&c, KEY_RIGHT);
    assert(c.yaw == -3140);
    key(&c, KEY_DOWN);
    key(&c, KEY_EQUAL);
    assert(c.pitch == 262 && c.zoom == 110 && c.nudges == 14);
    key(&c, KEY_R);
    assert(!c.yaw && !c.pitch && c.zoom == 100 && c.resets == 2);
    key(&c, KEY_ESC);
    key(&c, KEY_LEFT);
    assert(c.quit && c.yaw == 0);
    puts("Tide controls passed");
    return 0;
}
