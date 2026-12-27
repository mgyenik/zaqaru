// An app with a JavaScript half, for web/test-companion.mjs: it shows the
// text it is sent, logs all it is sent, and says when select is pressed.
#include <pebble.h>

static Window *s_window;
static TextLayer *s_text;
static char s_shown[64] = "waiting";
static int s_presses;

static void received(DictionaryIterator *in, void *context) {
  Tuple *text = dict_find(in, MESSAGE_KEY_TEXT);
  Tuple *number = dict_find(in, MESSAGE_KEY_NUMBER);
  Tuple *bytes = dict_find(in, MESSAGE_KEY_BYTES);
  if (text) {
    snprintf(s_shown, sizeof(s_shown), "%s", text->value->cstring);
    text_layer_set_text(s_text, s_shown);
  }
  APP_LOG(APP_LOG_LEVEL_INFO, "got %s, %d, %d bytes ending %d", text ? text->value->cstring : "no text",
          number ? (int)number->value->int32 : 0, bytes ? bytes->length : 0,
          bytes ? bytes->value->data[bytes->length - 1] : 0);
}

static void pressed(ClickRecognizerRef recognizer, void *context) {
  DictionaryIterator *out;
  if (app_message_outbox_begin(&out) != APP_MSG_OK) return;
  dict_write_int32(out, MESSAGE_KEY_PRESSED, ++s_presses);
  dict_write_cstring(out, MESSAGE_KEY_TEXT, s_shown);
  app_message_outbox_send();
}

static void clicks(void *context) { window_single_click_subscribe(BUTTON_ID_SELECT, pressed); }

int main(void) {
  s_window = window_create();
  window_set_background_color(s_window, GColorCobaltBlue);
  window_set_click_config_provider(s_window, clicks);
  s_text = text_layer_create(GRect(20, 100, 220, 60));
  text_layer_set_font(s_text, fonts_get_system_font(FONT_KEY_GOTHIC_28_BOLD));
  text_layer_set_text_alignment(s_text, GTextAlignmentCenter);
  text_layer_set_text(s_text, s_shown);
  layer_add_child(window_get_root_layer(s_window), text_layer_get_layer(s_text));
  app_message_register_inbox_received(received);
  app_message_open(2048, 256);
  window_stack_push(s_window, false);
  app_event_loop();
}
