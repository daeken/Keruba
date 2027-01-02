/* SPDX-License-Identifier: MIT */
#ifndef KERUBA_SEAT_EVENTS_H
#define KERUBA_SEAT_EVENTS_H
#include <linux/input.h>
#include <stddef.h>
#include "seat-keys.h"

/* Keep the whole chord in one write. Each press and release is a separate
 * report so libinput sees the intended modifier state at the key event. */
struct seat_batch {
    struct input_event events[20];
    size_t count;
    bool pointer;
};

static inline void seat_event(struct seat_batch *b, unsigned type, unsigned code, int value)
{
    b->events[b->count++] = (struct input_event){.type = type, .code = code, .value = value};
}

static inline void seat_button(struct seat_batch *b, unsigned key, int value)
{
    seat_event(b, EV_KEY, key, value);
    seat_event(b, EV_SYN, SYN_REPORT, 0);
}

static inline struct seat_batch seat_events(struct seat_action a)
{
    struct seat_batch b = {0};
    if (a.kind == SEAT_MOVE) {
        b.pointer = true;
        if (a.x) seat_event(&b, EV_REL, REL_X, a.x);
        if (a.y) seat_event(&b, EV_REL, REL_Y, a.y);
        seat_event(&b, EV_SYN, SYN_REPORT, 0);
    } else if (a.kind == SEAT_CLICK) {
        b.pointer = true;
        seat_button(&b, a.key, 1);
        seat_button(&b, a.key, 0);
    } else if (a.kind == SEAT_KEY) {
        static const struct { unsigned mask, key; } mods[] = {
            {SEAT_META, KEY_LEFTMETA}, {SEAT_CTRL, KEY_LEFTCTRL},
            {SEAT_ALT, KEY_LEFTALT}, {SEAT_SHIFT, KEY_LEFTSHIFT},
        };
        const size_t n = sizeof(mods) / sizeof(mods[0]);
        for (size_t i = 0; i < n; ++i)
            if (a.mods & mods[i].mask) seat_button(&b, mods[i].key, 1);
        seat_button(&b, a.key, 1);
        seat_button(&b, a.key, 0);
        for (size_t i = n; i > 0; --i)
            if (a.mods & mods[i - 1].mask) seat_button(&b, mods[i - 1].key, 0);
    }
    return b;
}
#endif
