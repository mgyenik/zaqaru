#!/bin/sh
# Makes speex.wasm: the decoder half of Speex 1.2.1, by clang and wasm-ld.
#
#   sh build.sh SPEEX     a checkout of https://github.com/xiph/speex at Speex-1.2.1
set -eu
here=$(cd "$(dirname "$0")" && pwd)
lib=$1/libspeex
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/speex"
cp "$1"/include/speex/*.h "$work/speex/"
printf '#include <stdint.h>\ntypedef int16_t spx_int16_t;\ntypedef uint16_t spx_uint16_t;\ntypedef int32_t spx_int32_t;\ntypedef uint32_t spx_uint32_t;\n' > "$work/speex/speex_config_types.h"
# What of a C library's headers Speex asks for.
: > "$work/stdio.h"
: > "$work/math.h"
printf '#include <stddef.h>\nvoid *calloc(size_t, size_t);\nvoid *realloc(void *, size_t);\nvoid free(void *);\n' > "$work/stdlib.h"
printf '#include <stddef.h>\n#define memcpy __builtin_memcpy\n#define memmove __builtin_memmove\n#define memset __builtin_memset\n' > "$work/string.h"
clang ${LD:+-fuse-ld="$LD"} --target=wasm32 -O2 -mbulk-memory -nostdlib -ffreestanding -DHAVE_CONFIG_H -I"$here" -I"$work" -I"$lib" -w \
  -Wl,--no-entry -Wl,--gc-sections -Wl,--strip-all -Wl,-z,stack-size=65536 -ffunction-sections -fdata-sections \
  "$lib"/bits.c "$lib"/cb_search.c "$lib"/exc_*.c "$lib"/filters.c "$lib"/gain_table*.c "$lib"/hexc_*.c "$lib"/high_lsp_tables.c \
  "$lib"/lpc.c "$lib"/lsp.c "$lib"/lsp_tables_nb.c "$lib"/ltp.c "$lib"/modes.c "$lib"/modes_wb.c "$lib"/nb_celp.c "$lib"/quant_lsp.c \
  "$lib"/sb_celp.c "$lib"/speex.c "$lib"/speex_callbacks.c "$lib"/stereo.c "$lib"/vq.c "$lib"/window.c \
  "$here/decoder.c" -o "$here/speex.wasm"
