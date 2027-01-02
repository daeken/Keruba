/* SPDX-License-Identifier: MIT */
#ifndef KERUBA_UINPUT_DEVICES_H
#define KERUBA_UINPUT_DEVICES_H

/* Match the two device descriptions recognized by coldplug.sh. */
#include <errno.h>
#include <fcntl.h>
#include <linux/uinput.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>

#define COUNT(a) (sizeof(a) / sizeof((a)[0]))
enum { DEVICES = 2, VENDOR = 0x4b52, VERSION = 1 };
static const unsigned keyboard_keys[] = {
    KEY_ESC, KEY_GRAVE, KEY_1, KEY_2, KEY_3, KEY_4, KEY_5, KEY_6, KEY_7, KEY_8, KEY_9, KEY_0,
    KEY_MINUS, KEY_EQUAL, KEY_BACKSPACE, KEY_TAB, KEY_Q, KEY_W, KEY_E, KEY_R, KEY_T, KEY_Y,
    KEY_U, KEY_I, KEY_O, KEY_P, KEY_LEFTBRACE, KEY_RIGHTBRACE, KEY_BACKSLASH, KEY_CAPSLOCK,
    KEY_A, KEY_S, KEY_D, KEY_F, KEY_G, KEY_H, KEY_J, KEY_K, KEY_L, KEY_SEMICOLON,
    KEY_APOSTROPHE, KEY_ENTER, KEY_LEFTSHIFT, KEY_Z, KEY_X, KEY_C, KEY_V, KEY_B, KEY_N, KEY_M,
    KEY_COMMA, KEY_DOT, KEY_SLASH, KEY_RIGHTSHIFT, KEY_LEFTCTRL, KEY_LEFTMETA, KEY_LEFTALT,
    KEY_SPACE, KEY_RIGHTALT, KEY_RIGHTMETA, KEY_RIGHTCTRL, KEY_LEFT, KEY_RIGHT, KEY_UP, KEY_DOWN,
    KEY_INSERT, KEY_DELETE, KEY_HOME, KEY_END, KEY_PAGEUP, KEY_PAGEDOWN,
    KEY_F1, KEY_F2, KEY_F3, KEY_F4, KEY_F5, KEY_F6, KEY_F7, KEY_F8, KEY_F9, KEY_F10, KEY_F11, KEY_F12,
};
static const unsigned mouse_keys[] = {BTN_LEFT, BTN_RIGHT, BTN_MIDDLE};
static const unsigned mouse_rel[] = {REL_X, REL_Y, REL_WHEEL};

struct spec {
    const char *name;
    unsigned product;
    const unsigned *keys;
    size_t key_count;
    const unsigned *rel;
    size_t rel_count;
};
static const struct spec specs[] = {
    {"Keruba Test Keyboard", 1, keyboard_keys, COUNT(keyboard_keys), NULL, 0},
    {"Keruba Test Mouse", 2, mouse_keys, COUNT(mouse_keys), mouse_rel, COUNT(mouse_rel)},
};

static bool system_failure(const char *operation)
{
    perror(operation);
    return false;
}

static bool capabilities(int fd, unsigned type, unsigned long request,
                         const unsigned *bits, size_t count)
{
    if (ioctl(fd, UI_SET_EVBIT, type) < 0)
        return system_failure("UI_SET_EVBIT");
    for (size_t i = 0; i < count; ++i) {
        if (ioctl(fd, request, bits[i]) < 0) {
            fprintf(stderr, "FAIL set uinput capability type=%u code=%u (%s)\n", type, bits[i], strerror(errno));
            return false;
        }
    }
    return true;
}

static bool configure_device(int fd, const struct spec *spec)
{
    int version = 0;
    if (ioctl(fd, UI_GET_VERSION, &version) < 0)
        return system_failure("UI_GET_VERSION");
    if (version < 5) {
        fprintf(stderr, "FAIL uinput version %d, need UI_DEV_SETUP support\n", version);
        return false;
    }
    struct uinput_setup setup = {.id = {BUS_VIRTUAL, VENDOR, spec->product, VERSION}};
    snprintf(setup.name, sizeof(setup.name), "%s", spec->name);
    if (!capabilities(fd, EV_KEY, UI_SET_KEYBIT, spec->keys, spec->key_count) ||
        (spec->rel_count && !capabilities(fd, EV_REL, UI_SET_RELBIT, spec->rel, spec->rel_count)))
        return false;
    if (ioctl(fd, UI_DEV_SETUP, &setup) < 0)
        return system_failure("UI_DEV_SETUP");
    if (ioctl(fd, UI_DEV_CREATE) < 0)
        return system_failure("UI_DEV_CREATE");
    return true;
}
#endif
