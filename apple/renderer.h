// crates/apple, for the app that shows the page.
#pragma once
#include <stdbool.h>
#include <stdint.h>

typedef struct Renderer Renderer;

enum {
  RENDERER_MESSAGE,
  RENDERER_LINK,
  RENDERER_FAILED,
  // The focused text field as JSON, as `Field::to_json` in crates/browser has it, after anything about it changes.
  RENDERER_FIELD,
  RENDERER_NO_FIELD,
  // `flag` set to show the keyboard, else to hide it.
  RENDERER_KEYBOARD,
  // The menu for the focused field's selection beside an area, "left top width height" in device pixels, or empty to
  // hide it.
  RENDERER_EDIT_MENU,
  // Text for the clipboard.
  RENDERER_COPY,
  // Asks for the clipboard's text, which goes to `renderer_pasted`.
  RENDERER_PASTE,
  // Asks for files of the types `<input accept>` names in `text`, several if `flag`, which go to `renderer_picked`.
  RENDERER_PICK_FILES,
  // localStorage as JSON, each time the page saves it. Only on tvOS, which can empty every folder an app has.
  RENDERER_STORAGE,
};

// What `renderer_edit` does to the focused field, with what each takes. Offsets count UTF-16 units.
enum {
  RENDERER_INSERT,       // text
  RENDERER_COMPOSE,      // text, with the caret `a` into it
  RENDERER_END_COMPOSE,
  RENDERER_DELETE_AROUND, // `a` before the selection and `b` after it
  RENDERER_SELECT,        // from `a` to the caret at `b`
  RENDERER_REPLACE,       // from `a` to `b` with text
  RENDERER_SET_TEXT,      // all of it
  RENDERER_COPY_SELECTION,
  RENDERER_CUT,
  RENDERER_PASTE_TEXT,    // text
  RENDERER_SELECT_ALL,
  RENDERER_ACTION,        // the keyboard's action key
};

// Called on the renderer's threads.
typedef void (*RendererTell)(void *data, int kind, const char *text, int flag);

// A frame that showed: how many swaps before the last one its own was, and how many seconds after its own it showed.
typedef struct {
  uint64_t ago;
  double after;
} RendererShown;

// OpenGL ES 2 or 3, called on the display's thread alone.
typedef struct {
  void *data;
  // Null once the context is current for the window, or what went wrong.
  const char *(*attach)(void *data);
  void (*detach)(void *data);
  void (*swap)(void *data);
  // Writes up to `most` of the frames that showed since it was last asked to `frames`, and returns how many.
  int (*shown)(void *data, RendererShown *frames, int most);
  const void *(*function)(void *data, const char *name);
} RendererScreen;

typedef struct {
  // In device pixels, with how many of those a CSS pixel is.
  uint32_t width, height;
  float scale;
  // What bars, corners and the like cover of each side, in device pixels: top, right, bottom and left.
  float insets[4];
  // What the keyboard covers of the bottom, in device pixels. The page is laid out above it.
  float keyboard;
} RendererShape;

typedef struct {
  // The page's folder, the address it believes it has, what runs before it and the name of its port.
  const char *folder, *address, *start_script, *port;
  const char *user_agent, *language;
  const char *cache, *data;
  // A copy of localStorage the app kept, put back where the page has none in its data folder. Null for none.
  const char *kept_storage;
  RendererShape shape;
  // 0 for none, as with a TV's remote, 1 for a finger and 2 for a mouse.
  int pointer;
  // Lets Safari's Web Inspector reach the page's scripts.
  bool is_inspectable;
  bool is_see_through;
  // The system's settings for the page's `prefers-reduced-motion` and `prefers-contrast`.
  bool reduced_motion, more_contrast;
  RendererScreen screen;
} RendererStart;

// A line of the log at its level: 1 for an error, 2 for a warning and 3 for a note. Called on any thread.
typedef void (*RendererLog)(int level, const char *line);

// Logs to `renderer.log` in `folder`, if any, and to `log`, before the first `renderer_start`; later calls change
// nothing. The run before's log stays beside it as `renderer.last.log`, and where a fatal signal or a panic ended that
// run, this is its report as the apps' `crash-report` message has it, which lasts as long as the process.
const char *renderer_log_to(const char *folder, RendererLog log);

Renderer *renderer_start(const RendererStart *start, RendererTell tell, void *data);
void renderer_stop(Renderer *);

// The app can draw until `renderer_detach` returns. The system ends apps that draw in the background.
void renderer_attach(const Renderer *, float refresh_rate);
void renderer_detach(const Renderer *);
void renderer_refresh_rate(const Renderer *, float refresh_rate);

void renderer_resize(const Renderer *, RendererShape);

enum { RENDERER_MOUSE, RENDERER_FINGER, RENDERER_PEN };
enum { RENDERER_DOWN, RENDERER_MOVE, RENDERER_UP, RENDERER_CANCEL, RENDERER_LEAVE };
// In device pixels, `age` seconds ago, with `buttons` as `PointerEvent.buttons` has them, where a finger that is down
// is the first.
void renderer_pointer(const Renderer *, uint32_t id, int kind, int phase, float x, float y, uint32_t buttons, float age);
// In device pixels.
void renderer_wheel(const Renderer *, float x, float y, float dx, float dy);
// `modifiers` as bits: 1 Shift, 2 Control, 4 Alt and 8 Meta.
void renderer_key(const Renderer *, const char *name, uint32_t code, bool is_down, uint32_t repeats, uint32_t modifiers);
void renderer_post(const Renderer *, const char *message);
void renderer_edit(const Renderer *, int kind, uint32_t a, uint32_t b, const char *text);
// The system put its keyboard away, so OK opens it again.
void renderer_keyboard_closed(const Renderer *);
// Null when the clipboard has no text.
void renderer_pasted(const Renderer *, const char *text);
// Side by side, each file's name, type and bytes; none when none were picked.
void renderer_picked(const Renderer *, uint32_t count, const char *const *names, const char *const *types,
                     const uint8_t *const *bytes, const uint64_t *lengths);
void renderer_see_through(const Renderer *, bool is_see_through);
void renderer_prefer(const Renderer *, bool reduced_motion, bool more_contrast);
// Glides the page to its top.
void renderer_scroll_to_top(const Renderer *);
// Out of sight, as in the background. Detaching for a moment is not.
void renderer_hidden(const Renderer *, bool is_hidden);
// Lets go of what can be made again.
void renderer_trim_memory(const Renderer *);
// In device pixels; a width of 0 fills the hole in again.
void renderer_cut(const Renderer *, float left, float top, float width, float height, float top_radius,
                  float bottom_radius);
