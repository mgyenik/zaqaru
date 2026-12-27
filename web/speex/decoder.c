// The Speex decoder, for WebAssembly: a frame in, 320 samples out. What of a
// C library Speex needs is here.
#include <stddef.h>
#include <stdint.h>
#include <speex/speex.h>

static _Alignas(16) uint8_t heap[256 * 1024];
static size_t used;
void *calloc(size_t n, size_t size) { // fresh each time: `open` starts over
  size_t at = (used + 15) & ~(size_t)15;
  if (at + n * size > sizeof heap) __builtin_trap();
  used = at + n * size;
  uint8_t *p = heap + at;
  for (size_t i = 0; i < n * size; i++) p[i] = 0;
  return p;
}
void *malloc(size_t size) { return calloc(1, size); }
void *realloc(void *p, size_t size) { (void)p; (void)size; __builtin_trap(); }
void free(void *p) { (void)p; }

static uint8_t frame[256];
static int16_t samples[640];
static void *decoder;
static SpeexBits bits;

__attribute__((export_name("frame"))) uint8_t *frame_at(void) { return frame; }
__attribute__((export_name("samples"))) int16_t *samples_at(void) { return samples; }
__attribute__((export_name("open"))) void open_(void) {
  used = 0;
  speex_bits_init(&bits);
  decoder = speex_decoder_init(&speex_wb_mode);
}
__attribute__((export_name("decode"))) int decode(int length) {
  speex_bits_read_from(&bits, (const char *)frame, length);
  return speex_decode_int(decoder, &bits, samples);
}
