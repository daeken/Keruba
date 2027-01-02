/* SPDX-License-Identifier: MIT */
#ifndef KERUBA_SEAT_KEYS_H
#define KERUBA_SEAT_KEYS_H

#include <stdbool.h>

#ifdef __linux__
#include <linux/input-event-codes.h>
#else
/* Linux input ABI values for building the decoder on a development host. */
enum {
    KEY_ESC = 1,
    KEY_1, KEY_2, KEY_3, KEY_4, KEY_5, KEY_6, KEY_7, KEY_8, KEY_9, KEY_0,
    KEY_MINUS, KEY_EQUAL, KEY_BACKSPACE, KEY_TAB,
    KEY_Q, KEY_W, KEY_E, KEY_R, KEY_T, KEY_Y, KEY_U, KEY_I, KEY_O, KEY_P,
    KEY_LEFTBRACE, KEY_RIGHTBRACE, KEY_ENTER,
    KEY_A = 30, KEY_S, KEY_D, KEY_F, KEY_G, KEY_H, KEY_J, KEY_K, KEY_L,
    KEY_SEMICOLON, KEY_APOSTROPHE, KEY_GRAVE, KEY_BACKSLASH = 43,
    KEY_Z, KEY_X, KEY_C, KEY_V, KEY_B, KEY_N, KEY_M, KEY_COMMA, KEY_DOT, KEY_SLASH,
    KEY_SPACE = 57,
    KEY_HOME = 102, KEY_UP, KEY_PAGEUP, KEY_LEFT, KEY_RIGHT,
    KEY_END, KEY_DOWN, KEY_PAGEDOWN, KEY_DELETE = 111,
    BTN_LEFT = 0x110, BTN_RIGHT,
};
#endif

enum seat_kind {
    SEAT_UNKNOWN, SEAT_KEY, SEAT_MOVE, SEAT_CLICK,
    SEAT_EXIT, SEAT_HELP, SEAT_SNAPSHOT, SEAT_PIXEL,
};

enum {
    SEAT_SHIFT = 1u << 0, SEAT_CTRL = 1u << 1,
    SEAT_ALT = 1u << 2, SEAT_META = 1u << 3,
    SEAT_PREFIX_BYTE = 0x1d, SEAT_TIMEOUT_MS = 180,
    SEAT_PIXEL_WIDTH = 1920, SEAT_PIXEL_HEIGHT = 1080,
};

struct seat_action {
    enum seat_kind kind;
    /* SEAT_PIXEL uses key for the SGR button code and mods for release (0 or 1). */
    unsigned key, mods;
    int x, y;
};

struct seat_decoder {
    enum { SEAT_IDLE, SEAT_ESC, SEAT_CSI, SEAT_SS3, SEAT_ESC_OTHER, SEAT_PIXEL_CSI } state;
    bool pixel_mouse;
    bool prefixed, exit_prefix;
    unsigned char parameter;
    unsigned char pixel_field, pixel_digits;
    unsigned pixel_values[3];
};

static inline bool seat_pending(const struct seat_decoder *s)
{
    return s->state != SEAT_IDLE || s->prefixed;
}

static inline struct seat_action seat_key(unsigned key, unsigned mods)
{
    if (key == 0)
        return (struct seat_action){.kind = SEAT_UNKNOWN};
    return (struct seat_action){.kind = SEAT_KEY, .key = key, .mods = mods};
}

static inline struct seat_action seat_ascii(unsigned char b)
{
    static const unsigned letters[] = {
        KEY_A, KEY_B, KEY_C, KEY_D, KEY_E, KEY_F, KEY_G, KEY_H, KEY_I,
        KEY_J, KEY_K, KEY_L, KEY_M, KEY_N, KEY_O, KEY_P, KEY_Q, KEY_R,
        KEY_S, KEY_T, KEY_U, KEY_V, KEY_W, KEY_X, KEY_Y, KEY_Z,
    };
    static const struct {
        char plain, shifted;
        unsigned key;
    } punctuation[] = {
        {'`', '~', KEY_GRAVE},
        {'1', '!', KEY_1}, {'2', '@', KEY_2}, {'3', '#', KEY_3},
        {'4', '$', KEY_4}, {'5', '%', KEY_5}, {'6', '^', KEY_6},
        {'7', '&', KEY_7}, {'8', '*', KEY_8}, {'9', '(', KEY_9},
        {'0', ')', KEY_0}, {'-', '_', KEY_MINUS}, {'=', '+', KEY_EQUAL},
        {'[', '{', KEY_LEFTBRACE}, {']', '}', KEY_RIGHTBRACE},
        {'\\', '|', KEY_BACKSLASH}, {';', ':', KEY_SEMICOLON},
        {'\'', '"', KEY_APOSTROPHE}, {',', '<', KEY_COMMA},
        {'.', '>', KEY_DOT}, {'/', '?', KEY_SLASH},
    };

    switch (b) {
    case '\r': case '\n': return seat_key(KEY_ENTER, 0);
    case '\b': case 0x7f: return seat_key(KEY_BACKSPACE, 0);
    case '\t': return seat_key(KEY_TAB, 0);
    case ' ': return seat_key(KEY_SPACE, 0);
    case 0x00: return seat_key(KEY_SPACE, SEAT_CTRL);
    case 0x1c: return seat_key(KEY_BACKSLASH, SEAT_CTRL);
    case 0x1e: return seat_key(KEY_6, SEAT_CTRL | SEAT_SHIFT);
    case 0x1f: return seat_key(KEY_MINUS, SEAT_CTRL | SEAT_SHIFT);
    }
    if (b >= 'a' && b <= 'z')
        return seat_key(letters[b - 'a'], 0);
    if (b >= 'A' && b <= 'Z')
        return seat_key(letters[b - 'A'], SEAT_SHIFT);
    if (b >= 1 && b <= 26)
        return seat_key(letters[b - 1], SEAT_CTRL);
    for (unsigned i = 0; i < sizeof(punctuation) / sizeof(punctuation[0]); ++i) {
        if (b == punctuation[i].plain)
            return seat_key(punctuation[i].key, 0);
        if (b == punctuation[i].shifted)
            return seat_key(punctuation[i].key, SEAT_SHIFT);
    }
    return (struct seat_action){.kind = SEAT_UNKNOWN};
}

static inline struct seat_action seat_shortcut(unsigned char b)
{
    switch (b) {
    case '\r': case '\n': return seat_key(KEY_ENTER, SEAT_META);
    case 'q': return seat_key(KEY_Q, SEAT_META | SEAT_SHIFT);
    case 'h': return seat_key(KEY_H, SEAT_META);
    case 'v': return seat_key(KEY_V, SEAT_META);
    case 'f': return seat_key(KEY_F, SEAT_META);
    case SEAT_PREFIX_BYTE: return seat_key(KEY_RIGHTBRACE, SEAT_CTRL);
    case 'i': return (struct seat_action){.kind = SEAT_MOVE, .y = -40};
    case 'j': return (struct seat_action){.kind = SEAT_MOVE, .x = -40};
    case 'k': return (struct seat_action){.kind = SEAT_MOVE, .y = 40};
    case 'l': return (struct seat_action){.kind = SEAT_MOVE, .x = 40};
    case ' ': return (struct seat_action){.kind = SEAT_CLICK, .key = BTN_LEFT};
    case 'r': return (struct seat_action){.kind = SEAT_CLICK, .key = BTN_RIGHT};
    case 'x': return (struct seat_action){.kind = SEAT_EXIT};
    case '?': return (struct seat_action){.kind = SEAT_HELP};
    case 'p': return (struct seat_action){.kind = SEAT_SNAPSHOT};
    default: return (struct seat_action){.kind = SEAT_UNKNOWN};
    }
}

static inline struct seat_action seat_escape_key(const struct seat_decoder *s,
                                                 unsigned char final)
{
    if (s->parameter == 0) {
        unsigned mods = s->prefixed ? SEAT_META : 0;
        switch (final) {
        case 'A': return seat_key(KEY_UP, mods);
        case 'B': return seat_key(KEY_DOWN, mods);
        case 'C': return seat_key(KEY_RIGHT, mods);
        case 'D': return seat_key(KEY_LEFT, mods);
        case 'H': if (!s->prefixed) return seat_key(KEY_HOME, 0); break;
        case 'F': if (!s->prefixed) return seat_key(KEY_END, 0); break;
        }
    }
    if (s->state == SEAT_CSI && final == '~' && !s->prefixed) {
        switch (s->parameter) {
        case '1': case '7': return seat_key(KEY_HOME, 0);
        case '3': return seat_key(KEY_DELETE, 0);
        case '4': case '8': return seat_key(KEY_END, 0);
        case '5': return seat_key(KEY_PAGEUP, 0);
        case '6': return seat_key(KEY_PAGEDOWN, 0);
        }
    }
    return (struct seat_action){.kind = SEAT_UNKNOWN};
}

static inline void seat_pixel_parameter(struct seat_decoder *s, unsigned char b)
{
    unsigned field = s->pixel_field;
    unsigned max_digits = field == 0 ? 2 : 4;
    if (b == ';' && s->pixel_digits && field < 2) {
        ++s->pixel_field;
        s->pixel_digits = 0;
    } else if (b >= '0' && b <= '9' && s->pixel_digits < max_digits) {
        s->pixel_values[field] = 10 * s->pixel_values[field] + (b - '0');
        ++s->pixel_digits;
    } else {
        /* Drain to the CSI final without interpreting any more parameters. */
        s->state = SEAT_CSI;
        s->parameter = 0xff;
    }
}

static inline struct seat_action seat_pixel_action(const struct seat_decoder *s,
                                                   unsigned char final)
{
    unsigned cb = s->pixel_values[0], x = s->pixel_values[1], y = s->pixel_values[2];
    bool release = final == 'm';
    bool motion_or_wheel = (cb >= 32 && cb <= 35) || cb == 64 || cb == 65;
    if ((final != 'M' && !release) || s->pixel_field != 2 || !s->pixel_digits ||
        x == 0 || x > SEAT_PIXEL_WIDTH || y == 0 || y > SEAT_PIXEL_HEIGHT ||
        (cb > 2 && (!motion_or_wheel || release)))
        return (struct seat_action){.kind = SEAT_UNKNOWN};
    return (struct seat_action){.kind = SEAT_PIXEL, .key = cb, .mods = release,
                                .x = (int)x - 1, .y = (int)y - 1};
}

static inline bool seat_finish(struct seat_decoder *s, struct seat_action *out,
                               struct seat_action action)
{
    *s = (struct seat_decoder){.pixel_mouse = s->pixel_mouse};
    *out = action;
    return true;
}

/* False leaves out untouched. Invalid sequences are consumed through their final. */
static inline bool seat_byte(struct seat_decoder *s, unsigned char b,
                             struct seat_action *out)
{
    struct seat_action action = {.kind = SEAT_UNKNOWN};
    /* The bridge can stop the session even if a packet was interrupted. */
    if (s->pixel_mouse && s->state != SEAT_IDLE) {
        if (s->exit_prefix && b == 'x')
            return seat_finish(s, out, (struct seat_action){.kind = SEAT_EXIT});
        s->exit_prefix = b == SEAT_PREFIX_BYTE;
    }
    switch (s->state) {
    case SEAT_IDLE:
        if (b == 0x1b) {
            s->state = SEAT_ESC;
            return false;
        }
        if (b == SEAT_PREFIX_BYTE && !s->prefixed) {
            s->prefixed = true;
            return false;
        }
        action = s->prefixed ? seat_shortcut(b) : seat_ascii(b);
        break;
    case SEAT_ESC:
        if (b == '[' || b == 'O') {
            s->state = b == '[' ? SEAT_CSI : SEAT_SS3;
            return false;
        }
        s->state = SEAT_ESC_OTHER;
        /* fall through */
    case SEAT_ESC_OTHER:
        if (b < 0x30 || b > 0x7e)
            return false;
        break;
    case SEAT_CSI:
    case SEAT_SS3:
        if (b < 0x40 || b > 0x7e) {
            if (b == '<' && s->pixel_mouse && !s->prefixed &&
                s->state == SEAT_CSI && !s->parameter) {
                s->state = SEAT_PIXEL_CSI;
                return false;
            }
            s->parameter = s->state == SEAT_CSI && !s->parameter &&
                           b >= '0' && b <= '9' ? b : 0xff;
            return false;
        }
        action = seat_escape_key(s, b);
        break;
    case SEAT_PIXEL_CSI:
        if (b < 0x40 || b > 0x7e) {
            seat_pixel_parameter(s, b);
            return false;
        }
        action = seat_pixel_action(s, b);
        break;
    }
    return seat_finish(s, out, action);
}

/* Call after SEAT_TIMEOUT_MS of silence when seat_pending is true. */
static inline bool seat_flush(struct seat_decoder *s, struct seat_action *out)
{
    if (!seat_pending(s))
        return false;
    return seat_finish(s, out, seat_key(s->state == SEAT_ESC && !s->prefixed ? KEY_ESC : 0, 0));
}

#endif
