/* SPDX-License-Identifier: MIT */
#define _POSIX_C_SOURCE 200809L
#include <assert.h>
#include <stdio.h>
#include "seat-events.h"

static void key(const struct seat_batch *b, size_t n, unsigned code, int value)
{
    const struct input_event *ev = &b->events[n * 2];
    assert(ev->type == EV_KEY && ev->code == code && ev->value == value);
    assert(ev[1].type == EV_SYN && ev[1].code == SYN_REPORT && ev[1].value == 0);
}

int main(void)
{
    struct seat_batch b = seat_events(seat_shortcut('q'));
    assert(b.count == 12 && !b.pointer);
    key(&b, 0, KEY_LEFTMETA, 1);
    key(&b, 1, KEY_LEFTSHIFT, 1);
    key(&b, 2, KEY_Q, 1);
    key(&b, 3, KEY_Q, 0);
    key(&b, 4, KEY_LEFTSHIFT, 0);
    key(&b, 5, KEY_LEFTMETA, 0);
    b = seat_events(seat_key(KEY_X, SEAT_CTRL | SEAT_SHIFT | SEAT_ALT | SEAT_META));
    assert(b.count == 20);
    for (unsigned i = 0; i < 5; ++i)
        key(&b, 9 - i, b.events[2 * i].code, 0);
    b = seat_events(seat_shortcut('r'));
    assert(b.count == 4 && b.pointer);
    key(&b, 0, BTN_RIGHT, 1);
    key(&b, 1, BTN_RIGHT, 0);
    b = seat_events(seat_shortcut('i'));
    assert(b.count == 2 && b.pointer);
    assert(b.events[0].type == EV_REL && b.events[0].code == REL_Y && b.events[0].value == -40);
    assert(b.events[1].type == EV_SYN && b.events[1].code == SYN_REPORT);
    for (unsigned c = 0; c < 256; ++c) {
        struct seat_action a = seat_ascii(c);
        b = seat_events(a);
        assert(!b.pointer);
        if (a.kind == SEAT_KEY) {
            assert(b.count >= 4 && b.count <= 12);
            for (size_t i = 0; i < b.count / 4; ++i) {
                unsigned code = b.events[2 * i].code;
                key(&b, i, code, 1);
                key(&b, b.count / 2 - i - 1, code, 0);
            }
        } else assert(!b.count);
    }
    assert(!seat_events(seat_shortcut('x')).count);
    assert(!seat_events(seat_shortcut('p')).count);
    puts("seat events: ok");
}
