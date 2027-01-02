// SPDX-License-Identifier: MIT
#ifndef KERUBA_TIDE_CONTROLS_H
#define KERUBA_TIDE_CONTROLS_H

#include <linux/input-event-codes.h>
#include "window.h"

/* One pointer gesture spans one full turn horizontally, half a turn
 * vertically. Keep integer milliradians for repeatable input and reset.
 * Both axes are measured from the press, independent of event rate. */
struct tide_controls {
    bool dragging, paused, quit;
    int yaw, pitch, zoom;
    int press_x, press_y, start_yaw, start_pitch;
    uint32_t revision, drags, scrolls, toggles, resets, nudges;
    double wheel;
};

static inline int tide_clamp(int value, int low, int high)
{
    return value < low ? low : value > high ? high : value;
}

static inline int tide_wrap(int yaw)
{
    return (yaw + 3142 + 6284) % 6284 - 3142;
}

static inline bool tide_running(const struct tide_controls *c)
{
    return !c->paused && !c->dragging;
}

static inline void tide_reset(struct tide_controls *c)
{
    c->dragging = false;
    c->yaw = c->pitch = 0;
    c->zoom = 100;
    c->wheel = 0;
    c->resets++;
    c->revision++;
}

static inline void tide_toggle(struct tide_controls *c)
{
    c->paused = !c->paused;
    c->toggles++;
    c->revision++;
}

static inline void tide_motion(struct tide_controls *c, const struct window_input *e)
{
    if (e->width < 1 || e->height < 1) return;
    int x = (int)(6284LL * tide_clamp(e->x, 0, e->width) / e->width);
    int y = (int)(3142LL * tide_clamp(e->y, 0, e->height) / e->height);
    if (!c->dragging) {
        c->press_x = x;
        c->press_y = y;
        c->start_yaw = c->yaw;
        c->start_pitch = c->pitch;
        c->dragging = true;
        c->drags++;
    } else {
        c->yaw = tide_wrap(c->start_yaw + x - c->press_x);
        c->pitch = tide_clamp(c->start_pitch + y - c->press_y, -1571, 1571);
    }
    c->revision++;
}

static inline void tide_input(void *context, const struct window_input *e)
{
    struct tide_controls *c = context;
    if (c->quit) return;
    switch (e->type) {
    case WINDOW_LEAVE:
    case WINDOW_RESIZE:
        if (c->dragging || e->type == WINDOW_RESIZE) {
            c->dragging = false;
            c->revision++;
        }
        break;
    case WINDOW_MOVE:
        if (c->dragging) tide_motion(c, e);
        break;
    case WINDOW_BUTTON:
        if (e->code == BTN_LEFT) {
            if (e->pressed || c->dragging) tide_motion(c, e);
            if (!e->pressed) c->dragging = false;
        } else if (e->pressed && e->code == BTN_RIGHT) {
            tide_reset(c);
        } else if (e->pressed && e->code == BTN_MIDDLE) {
            tide_toggle(c);
        }
        break;
    case WINDOW_SCROLL: {
        /* wl_pointer.axis uses a continuous distance. One wheel detent
         * from the serial controller is 15 logical units. */
        c->wheel -= e->scroll;
        int steps = (int)(c->wheel / 15.);
        c->wheel -= steps * 15.;
        c->scrolls++;
        if (steps) {
            c->zoom = tide_clamp(c->zoom + 10 * steps, 70, 180);
            c->revision++;
        }
        break;
    }
    case WINDOW_KEY:
        if (!e->pressed) break;
        switch (e->code) {
        case KEY_ESC: c->quit = true; return;
        case KEY_SPACE: tide_toggle(c); return;
        case KEY_R: tide_reset(c); return;
        case KEY_LEFT: c->yaw = tide_wrap(c->yaw - 262); break;
        case KEY_RIGHT: c->yaw = tide_wrap(c->yaw + 262); break;
        case KEY_UP: c->pitch = tide_clamp(c->pitch - 262, -1571, 1571); break;
        case KEY_DOWN: c->pitch = tide_clamp(c->pitch + 262, -1571, 1571); break;
        case KEY_EQUAL: c->zoom = tide_clamp(c->zoom + 10, 70, 180); break;
        case KEY_MINUS: c->zoom = tide_clamp(c->zoom - 10, 70, 180); break;
        default: return;
        }
        c->dragging = false;
        c->nudges++;
        c->revision++;
        break;
    case WINDOW_ENTER:
        break;
    }
}

#endif
