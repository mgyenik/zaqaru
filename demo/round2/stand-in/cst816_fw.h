/* SPDX-License-Identifier: Apache-2.0 */
/*
 * In place of the touch controller's own firmware, which its maker licenses
 * for use with its controllers only. The driver carries it to bring an old
 * controller up to date: it compares the version it holds, eleven bytes from
 * the end, with the controller's, and writes the rest only if they differ.
 * This holds the version the simulated controller has, and nothing to write.
 */
#pragma once

static const unsigned char app_bin[] = {
  /* start, length and checksum: nothing */
  0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
  /* the version, and what follows it */
  0x5a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};
