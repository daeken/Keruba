/* SPDX-License-Identifier: MIT */
#include "seat-keys.h"

#include <assert.h>
#include <stdio.h>

static void expect(struct seat_action a, enum seat_kind kind,
                   unsigned key, unsigned mods, int x, int y)
{
    assert(a.kind == kind && a.key == key && a.mods == mods);
    assert(a.x == x && a.y == y);
}

static struct seat_action decode(const char *bytes)
{
    struct seat_decoder decoder = {0};
    struct seat_action action = {0};
    for (; *bytes; ++bytes) {
        bool final = bytes[1] == '\0';
        assert(seat_byte(&decoder, (unsigned char)*bytes, &action) == final);
        assert(seat_pending(&decoder) != final);
    }
    assert(!seat_flush(&decoder, &action));
    return action;
}

static void test_ascii(void)
{
    static const unsigned letters[] = {
        KEY_A, KEY_B, KEY_C, KEY_D, KEY_E, KEY_F, KEY_G, KEY_H, KEY_I,
        KEY_J, KEY_K, KEY_L, KEY_M, KEY_N, KEY_O, KEY_P, KEY_Q, KEY_R,
        KEY_S, KEY_T, KEY_U, KEY_V, KEY_W, KEY_X, KEY_Y, KEY_Z,
    };
    static const char plain[] = "1234567890-=[]\\;',./`";
    static const char shifted[] = "!@#$%^&*()_+{}|:\"<>?~";
    static const unsigned punctuation[] = {
        KEY_1, KEY_2, KEY_3, KEY_4, KEY_5, KEY_6, KEY_7, KEY_8, KEY_9, KEY_0,
        KEY_MINUS, KEY_EQUAL, KEY_LEFTBRACE, KEY_RIGHTBRACE, KEY_BACKSLASH,
        KEY_SEMICOLON, KEY_APOSTROPHE, KEY_COMMA, KEY_DOT, KEY_SLASH, KEY_GRAVE,
    };
    struct seat_decoder decoder = {0};
    struct seat_action action = {0};
    for (unsigned i = 0; i < sizeof(letters) / sizeof(letters[0]); ++i) {
        char lower[] = {(char)('a' + i), 0};
        char upper[] = {(char)('A' + i), 0};
        expect(decode(lower), SEAT_KEY, letters[i], 0, 0, 0);
        expect(decode(upper), SEAT_KEY, letters[i], SEAT_SHIFT, 0, 0);
        unsigned char control = (unsigned char)(i + 1);
        if (control == '\b' || control == '\t' || control == '\n' || control == '\r')
            continue;
        assert(seat_byte(&decoder, control, &action));
        expect(action, SEAT_KEY, letters[i], SEAT_CTRL, 0, 0);
    }
    for (unsigned i = 0; i < sizeof(punctuation) / sizeof(punctuation[0]); ++i) {
        char normal[] = {plain[i], 0};
        char with_shift[] = {shifted[i], 0};
        expect(decode(normal), SEAT_KEY, punctuation[i], 0, 0, 0);
        expect(decode(with_shift), SEAT_KEY, punctuation[i], SEAT_SHIFT, 0, 0);
    }
    expect(decode(" "), SEAT_KEY, KEY_SPACE, 0, 0, 0);
    expect(decode("\r"), SEAT_KEY, KEY_ENTER, 0, 0, 0);
    expect(decode("\n"), SEAT_KEY, KEY_ENTER, 0, 0, 0);
    expect(decode("\b"), SEAT_KEY, KEY_BACKSPACE, 0, 0, 0);
    expect(decode("\x7f"), SEAT_KEY, KEY_BACKSPACE, 0, 0, 0);
    expect(decode("\t"), SEAT_KEY, KEY_TAB, 0, 0, 0);
    assert(seat_byte(&decoder, 0, &action));
    expect(action, SEAT_KEY, KEY_SPACE, SEAT_CTRL, 0, 0);
    expect(decode("\x1c"), SEAT_KEY, KEY_BACKSLASH, SEAT_CTRL, 0, 0);
    expect(decode("\x1e"), SEAT_KEY, KEY_6, SEAT_CTRL | SEAT_SHIFT, 0, 0);
    expect(decode("\x1f"), SEAT_KEY, KEY_MINUS, SEAT_CTRL | SEAT_SHIFT, 0, 0);
    for (unsigned i = 0x80; i <= 0xff; ++i) {
        assert(seat_byte(&decoder, (unsigned char)i, &action));
        expect(action, SEAT_UNKNOWN, 0, 0, 0, 0);
    }
}

static void test_sequences(void)
{
    static const unsigned cursor[] = {
        KEY_UP, KEY_DOWN, KEY_RIGHT, KEY_LEFT, KEY_END, KEY_HOME,
    };
    static const char final[] = "ABCDFH";
    static const unsigned numeric[] = {
        KEY_HOME, 0, KEY_DELETE, KEY_END, KEY_PAGEUP, KEY_PAGEDOWN,
        KEY_HOME, KEY_END,
    };
    for (unsigned i = 0; i < sizeof(cursor) / sizeof(cursor[0]); ++i) {
        char csi[] = {0x1b, '[', final[i], 0};
        char ss3[] = {0x1b, 'O', final[i], 0};
        expect(decode(csi), SEAT_KEY, cursor[i], 0, 0, 0);
        expect(decode(ss3), SEAT_KEY, cursor[i], 0, 0, 0);
        if (i < 4) {
            char prefixed_csi[] = {SEAT_PREFIX_BYTE, 0x1b, '[', final[i], 0};
            char prefixed_ss3[] = {SEAT_PREFIX_BYTE, 0x1b, 'O', final[i], 0};
            expect(decode(prefixed_csi), SEAT_KEY, cursor[i], SEAT_META, 0, 0);
            expect(decode(prefixed_ss3), SEAT_KEY, cursor[i], SEAT_META, 0, 0);
        }
    }
    for (unsigned i = 0; i < sizeof(numeric) / sizeof(numeric[0]); ++i) {
        char code[] = {0x1b, '[', (char)('1' + i), '~', 0};
        expect(decode(code), numeric[i] ? SEAT_KEY : SEAT_UNKNOWN, numeric[i], 0, 0, 0);
    }
    expect(decode("\x1b[1;2A"), SEAT_UNKNOWN, 0, 0, 0, 0);
    expect(decode("\x1b[?25h"), SEAT_UNKNOWN, 0, 0, 0, 0);
    expect(decode("\x1b[\xff" "0q"), SEAT_UNKNOWN, 0, 0, 0, 0);
    expect(decode("\x1b[\x1dx"), SEAT_UNKNOWN, 0, 0, 0, 0);
    expect(decode("\x1bO7~"), SEAT_UNKNOWN, 0, 0, 0, 0);
    expect(decode("\x1b(B"), SEAT_UNKNOWN, 0, 0, 0, 0);
    expect(decode("\x1d\x1b[H"), SEAT_UNKNOWN, 0, 0, 0, 0);
    expect(decode("\x1d\x1b[999999999999999999999x"), SEAT_UNKNOWN, 0, 0, 0, 0);
}

static void test_shortcuts(void)
{
    expect(decode("\x1d\r"), SEAT_KEY, KEY_ENTER, SEAT_META, 0, 0);
    expect(decode("\x1d\n"), SEAT_KEY, KEY_ENTER, SEAT_META, 0, 0);
    expect(decode("\x1dq"), SEAT_KEY, KEY_Q, SEAT_META | SEAT_SHIFT, 0, 0);
    expect(decode("\x1dh"), SEAT_KEY, KEY_H, SEAT_META, 0, 0);
    expect(decode("\x1dv"), SEAT_KEY, KEY_V, SEAT_META, 0, 0);
    expect(decode("\x1d" "f"), SEAT_KEY, KEY_F, SEAT_META, 0, 0);
    expect(decode("\x1d\x1d"), SEAT_KEY, KEY_RIGHTBRACE, SEAT_CTRL, 0, 0);
    expect(decode("\x1di"), SEAT_MOVE, 0, 0, 0, -40);
    expect(decode("\x1dj"), SEAT_MOVE, 0, 0, -40, 0);
    expect(decode("\x1dk"), SEAT_MOVE, 0, 0, 0, 40);
    expect(decode("\x1dl"), SEAT_MOVE, 0, 0, 40, 0);
    expect(decode("\x1d "), SEAT_CLICK, BTN_LEFT, 0, 0, 0);
    expect(decode("\x1dr"), SEAT_CLICK, BTN_RIGHT, 0, 0, 0);
    expect(decode("\x1dx"), SEAT_EXIT, 0, 0, 0, 0);
    expect(decode("\x1d?"), SEAT_HELP, 0, 0, 0, 0);
    expect(decode("\x1dp"), SEAT_SNAPSHOT, 0, 0, 0, 0);
    expect(decode("\x1dz"), SEAT_UNKNOWN, 0, 0, 0, 0);
    expect(decode("\x1d\xff"), SEAT_UNKNOWN, 0, 0, 0, 0);
}

static void test_flush(void)
{
    static const char *const incomplete[] = {
        "\x1b", "\x1b[", "\x1b[1", "\x1bO", "\x1b(",
        "\x1d", "\x1d\x1b", "\x1d\x1b[1",
    };
    struct seat_decoder decoder = {0};
    struct seat_action action = {.kind = SEAT_HELP};
    assert(!seat_flush(&decoder, &action));
    expect(action, SEAT_HELP, 0, 0, 0, 0);
    for (unsigned i = 0; i < sizeof(incomplete) / sizeof(incomplete[0]); ++i) {
        for (const char *b = incomplete[i]; *b; ++b) {
            assert(!seat_byte(&decoder, (unsigned char)*b, &action));
            assert(seat_pending(&decoder));
            expect(action, SEAT_HELP, 0, 0, 0, 0);
        }
        assert(seat_flush(&decoder, &action));
        if (i == 0)
            expect(action, SEAT_KEY, KEY_ESC, 0, 0, 0);
        else
            expect(action, SEAT_UNKNOWN, 0, 0, 0, 0);
        assert(!seat_pending(&decoder));
        assert(!seat_flush(&decoder, &action));
        assert(seat_byte(&decoder, 'x', &action));
        expect(action, SEAT_KEY, KEY_X, 0, 0, 0);
        action = (struct seat_action){.kind = SEAT_HELP};
    }
    assert(!seat_byte(&decoder, 0x1b, &action));
    assert(!seat_byte(&decoder, '[', &action));
    assert(seat_byte(&decoder, 'x', &action));
    expect(action, SEAT_UNKNOWN, 0, 0, 0, 0);
    assert(seat_byte(&decoder, 'x', &action));
    expect(action, SEAT_KEY, KEY_X, 0, 0, 0);
}

int main(void)
{
    test_ascii();
    test_sequences();
    test_shortcuts();
    test_flush();
    puts("seat keys: ok");
    return 0;
}
