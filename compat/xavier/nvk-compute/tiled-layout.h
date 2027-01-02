// SPDX-License-Identifier: MIT
// Word offsets and row pitches match compat/xavier/cuda/runtime/tiled.cu.
#define TILE 16
#define ROWS 37
#define INNER 29
#define COLS 43
#define LDA 32
#define LDB 48
#define LDC 47
#define GUARD_WORDS 7
#define A_OFFSET GUARD_WORDS
#define B_OFFSET (A_OFFSET + ROWS * LDA + GUARD_WORDS)
#define BIAS_OFFSET (B_OFFSET + INNER * LDB + GUARD_WORDS)
#define PRODUCT_OFFSET (BIAS_OFFSET + COLS + GUARD_WORDS)
#define RESULT_OFFSET (PRODUCT_OFFSET + ROWS * LDC + GUARD_WORDS)
#define TILED_WORDS (RESULT_OFFSET + ROWS * LDC + GUARD_WORDS)
