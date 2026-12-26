// The Pebble bench's own app: what the watch's clock says and where it
// thinks it is, and a count of the presses and taps it has been given —
// enough to see that an app sent to the watch over Pebble Protocol was
// loaded, runs, draws, keeps time and hears its buttons and its screen.

#include <pebble.h>

static Window *s_window;
static TextLayer *s_title, *s_time, *s_zone, *s_count;
static char s_time_text[16], s_zone_text[48], s_count_text[32];
static int s_presses;

static void show_time(struct tm *now) {
  strftime(s_time_text, sizeof(s_time_text), clock_is_24h_style() ? "%H:%M:%S" : "%I:%M:%S", now);
  text_layer_set_text(s_time, s_time_text);
  clock_get_timezone(s_zone_text, sizeof(s_zone_text));
  text_layer_set_text(s_zone, s_zone_text);
}

static void show_count(void) {
  snprintf(s_count_text, sizeof(s_count_text), "%d press%s", s_presses, s_presses == 1 ? "" : "es");
  text_layer_set_text(s_count, s_count_text);
}

static void ticked(struct tm *now, TimeUnits changed) {
  show_time(now);
}

static void pressed(ClickRecognizerRef recognizer, void *context) {
  s_presses++;
  show_count();
  vibes_short_pulse();
}

static void clicks(void *context) {
  window_single_click_subscribe(BUTTON_ID_UP, pressed);
  window_single_click_subscribe(BUTTON_ID_SELECT, pressed);
  window_single_click_subscribe(BUTTON_ID_DOWN, pressed);
}

static TextLayer *line(Layer *root, int y, int height, const char *font, GColor colour) {
  GRect bounds = layer_get_bounds(root);
  TextLayer *layer = text_layer_create(GRect(0, y, bounds.size.w, height));
  text_layer_set_background_color(layer, GColorClear);
  text_layer_set_text_color(layer, colour);
  text_layer_set_font(layer, fonts_get_system_font(font));
  text_layer_set_text_alignment(layer, GTextAlignmentCenter);
  layer_add_child(root, text_layer_get_layer(layer));
  return layer;
}

static void loaded(Window *window) {
  Layer *root = window_get_root_layer(window);
  int middle = layer_get_bounds(root).size.h / 2;
  s_title = line(root, middle - 84, 30, FONT_KEY_GOTHIC_24_BOLD, GColorChromeYellow);
  text_layer_set_text(s_title, "zaqaru");
  s_time = line(root, middle - 50, 50, FONT_KEY_BITHAM_42_BOLD, GColorWhite);
  s_zone = line(root, middle + 6, 28, FONT_KEY_GOTHIC_24, GColorWhite);
  s_count = line(root, middle + 38, 28, FONT_KEY_GOTHIC_24, GColorMintGreen);
  time_t now = time(NULL);
  show_time(localtime(&now));
  show_count();
}

static void unloaded(Window *window) {
  text_layer_destroy(s_title);
  text_layer_destroy(s_time);
  text_layer_destroy(s_zone);
  text_layer_destroy(s_count);
}

int main(void) {
  s_window = window_create();
  window_set_background_color(s_window, GColorOxfordBlue);
  window_set_click_config_provider(s_window, clicks);
  window_set_window_handlers(s_window, (WindowHandlers){.load = loaded, .unload = unloaded});
  window_stack_push(s_window, true);
  tick_timer_service_subscribe(SECOND_UNIT, ticked);
  APP_LOG(APP_LOG_LEVEL_INFO, "the bench's app is up");
  app_event_loop();
  window_destroy(s_window);
}
