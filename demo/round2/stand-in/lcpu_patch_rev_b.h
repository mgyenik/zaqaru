/* SPDX-License-Identifier: Apache-2.0 */
/*
 * In place of the patch to the Bluetooth processor's ROM, which its maker
 * licenses for use with its chips only. The driver copies it to that
 * processor's memory before starting it. The simulator has no such
 * processor, nor its ROM: it answers as a Bluetooth controller at the
 * mailbox between the two, and what is copied here is never run.
 */
#pragma once

#include <stdint.h>

static const uint32_t sf32lb52_lcpu_patch_hdr[] = {0, 0};

static const uint32_t sf32lb52_lcpu_patch_entries[][2] = {{0, 0}};

static const uint32_t sf32lb52_lcpu_patch_code[] = {0};
