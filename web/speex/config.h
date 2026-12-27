#include <stddef.h>
#define FIXED_POINT 1
#define DISABLE_FLOAT_API 1
#define DISABLE_VBR 1
#define DISABLE_WARNINGS 1
#define DISABLE_NOTIFICATIONS 1
#define VAR_ARRAYS 1
#define EXPORT
#define SPEEX_MAJOR_VERSION 1
#define SPEEX_MINOR_VERSION 2
#define SPEEX_MICRO_VERSION 1
#define SPEEX_EXTRA_VERSION ""
#define SPEEX_VERSION "1.2.1"
void *calloc(size_t, size_t);
void free(void *);
#define OVERRIDE_SPEEX_FATAL 1
#define OVERRIDE_SPEEX_PUTC 1
#define _speex_fatal(str, file, line) __builtin_trap()
#define _speex_putc(ch, file)
