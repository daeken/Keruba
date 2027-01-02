/* SPDX-License-Identifier: MIT */
#ifndef KERUBA_VIRTUAL_POINTER_H
#define KERUBA_VIRTUAL_POINTER_H
#include <stdbool.h>

struct seat_action;
struct pixel_pointer;

/* Optional transport for absolute motion in the full-screen video viewer.
 * The regular serial keyboard and relative mouse keep using uinput. */
struct pixel_pointer *pixel_open(const char *socket);
bool pixel_send(struct pixel_pointer *pointer, const struct seat_action *action);
void pixel_close(struct pixel_pointer *pointer);
#endif
