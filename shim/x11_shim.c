/* Minimal, stateless C FFI shim for Xlib, Xft, Fontconfig, Xinerama, and POSIX.
 * All window manager, drawing, layout, and protocol logic lives in Lean 4. */
#include <lean/lean.h>

#include <X11/Xatom.h>
#include <X11/Xft/Xft.h>
#include <X11/Xlib.h>
#include <X11/Xproto.h>
#include <X11/Xutil.h>
#ifdef XINERAMA
#include <X11/extensions/Xinerama.h>
#endif

#include <errno.h>
#include <locale.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

/* =========================================================================
 * Single Generic Opaque Handle (`RawPtr`) & Constructors
 * ========================================================================= */

typedef struct {
  void *ptr;
} BoxedPtr;

static lean_external_class *g_ptr_class = NULL;

static void ptr_finalize(void *p) { free(p); }
static void ptr_foreach(void *p, b_lean_obj_arg f) {
  (void)p;
  (void)f;
}

static lean_external_class *get_ptr_class(void) {
  if (!g_ptr_class)
    g_ptr_class = lean_register_external_class(ptr_finalize, ptr_foreach);
  return g_ptr_class;
}

static inline lean_object *wrap_ptr(void *ptr) {
  BoxedPtr *box = (BoxedPtr *)malloc(sizeof(BoxedPtr));
  if (!box)
    abort();
  box->ptr = ptr;
  return lean_alloc_external(get_ptr_class(), box);
}

static inline void *unwrap_ptr(b_lean_obj_arg obj) {
  return ((BoxedPtr *)lean_get_external_data(obj))->ptr;
}

static inline void clear_ptr(b_lean_obj_arg obj) {
  ((BoxedPtr *)lean_get_external_data(obj))->ptr = NULL;
}

static inline Display *as_dpy(b_lean_obj_arg o) { return (Display *)unwrap_ptr(o); }
static inline lean_object *ok_unit(void) { return lean_io_result_mk_ok(lean_box(0)); }
static inline lean_object *ok_bool(int b) { return lean_io_result_mk_ok(lean_box(b ? 1 : 0)); }
static inline lean_object *ok_u32(uint32_t v) { return lean_io_result_mk_ok(lean_box_uint32(v)); }
static inline lean_object *ok_i32(int32_t v) { return ok_u32((uint32_t)v); }
static inline lean_object *ok_u64(uint64_t v) { return lean_io_result_mk_ok(lean_box_uint64(v)); }
static inline lean_object *mk_none(void) { return lean_box(0); }

static inline lean_object *mk_some(lean_object *v) {
  lean_object *o = lean_alloc_ctor(1, 1, 0);
  lean_ctor_set(o, 0, v);
  return o;
}

static inline lean_object *mk_prod(lean_object *a, lean_object *b) {
  lean_object *o = lean_alloc_ctor(0, 2, 0);
  lean_ctor_set(o, 0, a);
  lean_ctor_set(o, 1, b);
  return o;
}

static inline lean_object *mk_rect(int32_t x, int32_t y, int32_t w, int32_t h) {
  lean_object *o = lean_alloc_ctor(0, 0, 16);
  lean_ctor_set_uint32(o, 0, (uint32_t)x);
  lean_ctor_set_uint32(o, 4, (uint32_t)y);
  lean_ctor_set_uint32(o, 8, (uint32_t)w);
  lean_ctor_set_uint32(o, 12, (uint32_t)h);
  return o;
}

/* =========================================================================
 * Minimal POSIX Primitives
 * ========================================================================= */

LEAN_EXPORT lean_obj_res posix_set_locale_ctype(void) {
  return ok_bool(setlocale(LC_CTYPE, "") != NULL);
}

LEAN_EXPORT lean_obj_res posix_setup_sigchld(void) {
  struct sigaction sa;
  sigemptyset(&sa.sa_mask);
  sa.sa_flags = SA_NOCLDSTOP | SA_NOCLDWAIT | SA_RESTART;
  sa.sa_handler = SIG_IGN;
  sigaction(SIGCHLD, &sa, NULL);
  while (waitpid(-1, NULL, WNOHANG) > 0)
    ;
  return ok_unit();
}

LEAN_EXPORT lean_obj_res posix_spawn_detached(b_lean_obj_arg dpy_obj, b_lean_obj_arg argv_obj) {
  Display *dpy = as_dpy(dpy_obj);
  size_t argc = lean_array_size(argv_obj);
  if (argc == 0)
    return ok_unit();
  char **argv = (char **)calloc(argc + 1, sizeof(char *));
  if (!argv)
    return ok_unit();
  for (size_t i = 0; i < argc; i++)
    argv[i] = (char *)lean_string_cstr(lean_array_get_core(argv_obj, i));
  if (fork() == 0) {
    struct sigaction sa;
    if (dpy)
      close(ConnectionNumber(dpy));
    setsid();
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = 0;
    sa.sa_handler = SIG_DFL;
    sigaction(SIGCHLD, &sa, NULL);
    execvp(argv[0], argv);
    fprintf(stderr, "dwm: execvp '%s' failed: %s\n", argv[0], strerror(errno));
    _exit(1);
  }
  free(argv);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res posix_spawn_wait(b_lean_obj_arg dpy_obj, b_lean_obj_arg argv_obj) {
  Display *dpy = as_dpy(dpy_obj);
  size_t argc = lean_array_size(argv_obj);
  if (argc == 0)
    return ok_i32(0);
  char **argv = (char **)calloc(argc + 1, sizeof(char *));
  if (!argv)
    return ok_i32(-1);
  for (size_t i = 0; i < argc; i++)
    argv[i] = (char *)lean_string_cstr(lean_array_get_core(argv_obj, i));
  struct sigaction old_sa, dfl_sa;
  sigemptyset(&dfl_sa.sa_mask);
  dfl_sa.sa_flags = 0;
  dfl_sa.sa_handler = SIG_DFL;
  sigaction(SIGCHLD, &dfl_sa, &old_sa);
  pid_t pid = fork();
  if (pid == 0) {
    if (dpy)
      close(ConnectionNumber(dpy));
    execvp(argv[0], argv);
    fprintf(stderr, "dwm: execvp '%s' failed: %s\n", argv[0], strerror(errno));
    _exit(127);
  }
  int status = -1;
  if (pid > 0) {
    while (waitpid(pid, &status, 0) < 0 && errno == EINTR)
      ;
  }
  sigaction(SIGCHLD, &old_sa, NULL);
  while (waitpid(-1, NULL, WNOHANG) > 0)
    ;
  free(argv);
  return ok_i32(pid > 0 ? status : -1);
}

LEAN_EXPORT lean_obj_res posix_is_executable(b_lean_obj_arg path_obj) {
  const char *path = lean_string_cstr(path_obj);
  struct stat sb;
  return ok_bool(stat(path, &sb) == 0 && S_ISREG(sb.st_mode) && access(path, X_OK) == 0);
}

/* =========================================================================
 * X11 Error Handler Callbacks
 * ========================================================================= */

static int (*g_xerrorxlib)(Display *, XErrorEvent *) = NULL;

static int cb_xerrorstart(Display *dpy, XErrorEvent *ee) {
  (void)dpy;
  (void)ee;
  fprintf(stderr, "dwm: another window manager is already running\n");
  exit(1);
  return -1;
}

static int cb_xerrordummy(Display *dpy, XErrorEvent *ee) {
  (void)dpy;
  (void)ee;
  return 0;
}

static int cb_xerror(Display *dpy, XErrorEvent *ee) {
  if (ee->error_code == BadWindow ||
      (ee->request_code == X_SetInputFocus && ee->error_code == BadMatch) ||
      (ee->request_code == X_PolyText8 && ee->error_code == BadDrawable) ||
      (ee->request_code == X_PolyFillRectangle && ee->error_code == BadDrawable) ||
      (ee->request_code == X_PolySegment && ee->error_code == BadDrawable) ||
      (ee->request_code == X_ConfigureWindow && ee->error_code == BadMatch) ||
      (ee->request_code == X_GrabButton && ee->error_code == BadAccess) ||
      (ee->request_code == X_GrabKey && ee->error_code == BadAccess) ||
      (ee->request_code == X_CopyArea && ee->error_code == BadDrawable))
    return 0;
  fprintf(stderr, "dwm: fatal error: request code=%d, error code=%d\n",
          ee->request_code, ee->error_code);
  return g_xerrorxlib ? g_xerrorxlib(dpy, ee) : 0;
}

LEAN_EXPORT lean_obj_res x11_set_error_handler_mode(uint32_t mode) {
  if (mode == 0)
    g_xerrorxlib = XSetErrorHandler(cb_xerrorstart);
  else if (mode == 1)
    XSetErrorHandler(cb_xerror);
  else
    XSetErrorHandler(cb_xerrordummy);
  return ok_unit();
}

/* =========================================================================
 * Trivial 1-to-1 Xlib Wrappers
 * ========================================================================= */

LEAN_EXPORT lean_obj_res x11_open_display(b_lean_obj_arg name_obj) {
  const char *name = lean_string_cstr(name_obj);
  Display *dpy = XOpenDisplay(name[0] ? name : NULL);
  return lean_io_result_mk_ok(dpy ? mk_some(wrap_ptr(dpy)) : mk_none());
}

LEAN_EXPORT lean_obj_res x11_close_display(b_lean_obj_arg dpy_obj) {
  Display *dpy = as_dpy(dpy_obj);
  if (dpy) {
    XCloseDisplay(dpy);
    clear_ptr(dpy_obj);
  }
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_supports_locale(void) { return ok_bool(XSupportsLocale()); }
LEAN_EXPORT lean_obj_res x11_default_screen(b_lean_obj_arg d) { return ok_i32(DefaultScreen(as_dpy(d))); }
LEAN_EXPORT lean_obj_res x11_display_width(b_lean_obj_arg d, uint32_t s) { return ok_i32(DisplayWidth(as_dpy(d), (int)s)); }
LEAN_EXPORT lean_obj_res x11_display_height(b_lean_obj_arg d, uint32_t s) { return ok_i32(DisplayHeight(as_dpy(d), (int)s)); }
LEAN_EXPORT lean_obj_res x11_root_window(b_lean_obj_arg d, uint32_t s) { return ok_u64((uint64_t)RootWindow(as_dpy(d), (int)s)); }
LEAN_EXPORT lean_obj_res x11_sync(b_lean_obj_arg d, uint8_t discard) { XSync(as_dpy(d), discard ? True : False); return ok_unit(); }
LEAN_EXPORT lean_obj_res x11_intern_atom(b_lean_obj_arg d, b_lean_obj_arg s, uint8_t only) {
  return ok_u64((uint64_t)XInternAtom(as_dpy(d), lean_string_cstr(s), only ? True : False));
}

#define X_VOID1_U64(name, fn, T) \
  LEAN_EXPORT lean_obj_res name(b_lean_obj_arg d, uint64_t a) { fn(as_dpy(d), (T)a); return ok_unit(); }
#define X_VOID2_U64(name, fn, T1, T2) \
  LEAN_EXPORT lean_obj_res name(b_lean_obj_arg d, uint64_t a, uint64_t b) { fn(as_dpy(d), (T1)a, (T2)b); return ok_unit(); }

X_VOID1_U64(x11_destroy_window, XDestroyWindow, Window)
X_VOID1_U64(x11_map_window, XMapWindow, Window)
X_VOID1_U64(x11_map_raised, XMapRaised, Window)
X_VOID1_U64(x11_map_subwindows, XMapSubwindows, Window)
X_VOID1_U64(x11_unmap_window, XUnmapWindow, Window)
X_VOID1_U64(x11_raise_window, XRaiseWindow, Window)
X_VOID1_U64(x11_add_to_save_set, XAddToSaveSet, Window)
X_VOID1_U64(x11_kill_client, XKillClient, XID)
X_VOID1_U64(x11_free_pixmap, XFreePixmap, Pixmap)
X_VOID1_U64(x11_free_gc, XFreeGC, GC)
X_VOID1_U64(x11_free_cursor, XFreeCursor, Cursor)

X_VOID2_U64(x11_set_window_border, XSetWindowBorder, Window, unsigned long)
X_VOID2_U64(x11_select_input, XSelectInput, Window, long)
X_VOID2_U64(x11_define_cursor, XDefineCursor, Window, Cursor)
X_VOID2_U64(x11_delete_property, XDeleteProperty, Window, Atom)
X_VOID2_U64(x11_set_transient_for_hint, XSetTransientForHint, Window, Window)
X_VOID2_U64(x11_set_foreground, XSetForeground, GC, unsigned long)

LEAN_EXPORT lean_obj_res x11_grab_server(b_lean_obj_arg d) { XGrabServer(as_dpy(d)); return ok_unit(); }
LEAN_EXPORT lean_obj_res x11_ungrab_server(b_lean_obj_arg d) { XUngrabServer(as_dpy(d)); return ok_unit(); }
LEAN_EXPORT lean_obj_res x11_set_close_down_destroy_all(b_lean_obj_arg d) { XSetCloseDownMode(as_dpy(d), DestroyAll); return ok_unit(); }
LEAN_EXPORT lean_obj_res x11_ungrab_pointer(b_lean_obj_arg d) { XUngrabPointer(as_dpy(d), CurrentTime); return ok_unit(); }
LEAN_EXPORT lean_obj_res x11_allow_events_replay_pointer(b_lean_obj_arg d) { XAllowEvents(as_dpy(d), ReplayPointer, CurrentTime); return ok_unit(); }
LEAN_EXPORT lean_obj_res x11_set_input_focus(b_lean_obj_arg d, uint64_t w) { XSetInputFocus(as_dpy(d), (Window)w, RevertToPointerRoot, CurrentTime); return ok_unit(); }
LEAN_EXPORT lean_obj_res x11_set_selection_owner(b_lean_obj_arg d, uint64_t sel, uint64_t w) { XSetSelectionOwner(as_dpy(d), (Atom)sel, (Window)w, CurrentTime); return ok_unit(); }
LEAN_EXPORT lean_obj_res x11_get_selection_owner(b_lean_obj_arg d, uint64_t sel) { return ok_u64((uint64_t)XGetSelectionOwner(as_dpy(d), (Atom)sel)); }
LEAN_EXPORT lean_obj_res x11_create_font_cursor(b_lean_obj_arg d, uint32_t shape) { return ok_u64((uint64_t)XCreateFontCursor(as_dpy(d), shape)); }
LEAN_EXPORT lean_obj_res x11_keysym_to_keycode(b_lean_obj_arg d, uint64_t ks) { return ok_u32((uint32_t)XKeysymToKeycode(as_dpy(d), (KeySym)ks)); }
LEAN_EXPORT lean_obj_res x11_keycode_to_keysym(b_lean_obj_arg d, uint32_t kc, uint32_t idx) {
  return ok_u64((uint64_t)XKeycodeToKeysym(as_dpy(d), (KeyCode)kc, (int)idx));
}
LEAN_EXPORT lean_obj_res x11_store_name(b_lean_obj_arg d, uint64_t w, b_lean_obj_arg s) {
  XStoreName(as_dpy(d), (Window)w, lean_string_cstr(s));
  return ok_unit();
}

/* =========================================================================
 * Generic Window / Geometry / Grab Primitives
 * ========================================================================= */

LEAN_EXPORT lean_obj_res x11_create_simple_window(
    b_lean_obj_arg d, uint64_t parent, uint32_t x, uint32_t y, uint32_t w,
    uint32_t h, uint32_t bw, uint64_t border, uint64_t bg) {
  Window win = XCreateSimpleWindow(as_dpy(d), (Window)parent, (int)(int32_t)x,
                                   (int)(int32_t)y, w ? w : 1u, h ? h : 1u,
                                   bw, (unsigned long)border, (unsigned long)bg);
  return ok_u64((uint64_t)win);
}

LEAN_EXPORT lean_obj_res x11_create_window(
    b_lean_obj_arg d, uint32_t screen, uint64_t parent, uint32_t x, uint32_t y,
    uint32_t w, uint32_t h, uint64_t value_mask, uint8_t override_redirect,
    uint8_t parent_relative_bg, uint64_t bg_pixel, uint64_t event_mask) {
  Display *dpy = as_dpy(d);
  XSetWindowAttributes wa;
  memset(&wa, 0, sizeof(wa));
  wa.override_redirect = override_redirect ? True : False;
  if (parent_relative_bg)
    wa.background_pixmap = ParentRelative;
  wa.background_pixel = (unsigned long)bg_pixel;
  wa.event_mask = (long)event_mask;
  Window win = XCreateWindow(dpy, (Window)parent, (int)(int32_t)x, (int)(int32_t)y,
                             w ? w : 1u, h ? h : 1u, 0, DefaultDepth(dpy, (int)screen),
                             CopyFromParent, DefaultVisual(dpy, (int)screen),
                             (unsigned long)value_mask, &wa);
  return ok_u64((uint64_t)win);
}

LEAN_EXPORT lean_obj_res x11_change_window_attributes(
    b_lean_obj_arg d, uint64_t win, uint64_t value_mask, uint64_t event_mask,
    uint64_t cursor, uint8_t override_redirect, uint64_t bg_pixel) {
  XSetWindowAttributes wa;
  memset(&wa, 0, sizeof(wa));
  wa.event_mask = (long)event_mask;
  wa.cursor = (Cursor)cursor;
  wa.override_redirect = override_redirect ? True : False;
  wa.background_pixel = (unsigned long)bg_pixel;
  XChangeWindowAttributes(as_dpy(d), (Window)win, (unsigned long)value_mask, &wa);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_move_window(b_lean_obj_arg d, uint64_t w, uint32_t x, uint32_t y) {
  XMoveWindow(as_dpy(d), (Window)w, (int)(int32_t)x, (int)(int32_t)y);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_move_resize_window(
    b_lean_obj_arg d, uint64_t win, uint32_t x, uint32_t y, uint32_t w, uint32_t h) {
  XMoveResizeWindow(as_dpy(d), (Window)win, (int)(int32_t)x, (int)(int32_t)y,
                    w ? w : 1u, h ? h : 1u);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_configure_window(
    b_lean_obj_arg d, uint64_t win, uint32_t mask, uint32_t x, uint32_t y,
    uint32_t w, uint32_t h, uint32_t bw, uint64_t sibling, uint32_t stack_mode) {
  XWindowChanges wc;
  wc.x = (int)(int32_t)x;
  wc.y = (int)(int32_t)y;
  wc.width = (int)(int32_t)w;
  wc.height = (int)(int32_t)h;
  if ((mask & CWWidth) && wc.width < 1) wc.width = 1;
  if ((mask & CWHeight) && wc.height < 1) wc.height = 1;
  wc.border_width = (int)(int32_t)bw;
  if ((mask & CWBorderWidth) && wc.border_width < 0) wc.border_width = 0;
  wc.sibling = (Window)sibling;
  wc.stack_mode = (int)(int32_t)stack_mode;
  XConfigureWindow(as_dpy(d), (Window)win, mask, &wc);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_reparent_window(b_lean_obj_arg d, uint64_t w, uint64_t p, uint32_t x, uint32_t y) {
  XReparentWindow(as_dpy(d), (Window)w, (Window)p, (int)(int32_t)x, (int)(int32_t)y);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_set_class_hint(b_lean_obj_arg d, uint64_t w, b_lean_obj_arg n, b_lean_obj_arg c) {
  XClassHint ch = {(char *)lean_string_cstr(n), (char *)lean_string_cstr(c)};
  XSetClassHint(as_dpy(d), (Window)w, &ch);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_grab_pointer(b_lean_obj_arg d, uint64_t root, uint64_t mask, uint64_t cur) {
  int r = XGrabPointer(as_dpy(d), (Window)root, False, (unsigned int)mask,
                       GrabModeAsync, GrabModeAsync, None, (Cursor)cur, CurrentTime);
  return ok_bool(r == GrabSuccess);
}

LEAN_EXPORT lean_obj_res x11_warp_pointer(b_lean_obj_arg d, uint64_t dst, uint32_t x, uint32_t y) {
  XWarpPointer(as_dpy(d), None, (Window)dst, 0, 0, 0, 0, (int)(int32_t)x, (int)(int32_t)y);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_grab_button(b_lean_obj_arg d, uint32_t btn, uint32_t mods, uint64_t w, uint32_t mask, uint8_t async) {
  XGrabButton(as_dpy(d), btn, mods, (Window)w, False, mask, async ? GrabModeAsync : GrabModeSync, GrabModeSync, None, None);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_ungrab_button(b_lean_obj_arg d, uint32_t btn, uint32_t mods, uint64_t w) {
  XUngrabButton(as_dpy(d), btn, mods, (Window)w);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_grab_key(b_lean_obj_arg d, uint32_t kc, uint32_t mods, uint64_t w) {
  XGrabKey(as_dpy(d), (int)kc, mods, (Window)w, True, GrabModeAsync, GrabModeAsync);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_ungrab_key(b_lean_obj_arg d, uint32_t kc, uint32_t mods, uint64_t w) {
  XUngrabKey(as_dpy(d), (int)kc, mods, (Window)w);
  return ok_unit();
}

/* =========================================================================
 * Queries, Hints, Properties, Events, Xinerama
 * ========================================================================= */

LEAN_EXPORT lean_obj_res x11_get_keyboard_mapping(b_lean_obj_arg d) {
  int start = 0, end = 0, skip = 0;
  XDisplayKeycodes(as_dpy(d), &start, &end);
  if (end < start)
    return lean_io_result_mk_ok(mk_prod(lean_box_uint32(0), mk_prod(lean_box_uint32(0), lean_alloc_array(0, 0))));
  KeySym *syms = XGetKeyboardMapping(as_dpy(d), (KeyCode)start, end - start + 1, &skip);
  if (!syms || skip <= 0) {
    if (syms) XFree(syms);
    return lean_io_result_mk_ok(mk_prod(lean_box_uint32(0), mk_prod(lean_box_uint32(0), lean_alloc_array(0, 0))));
  }
  size_t count = (size_t)(end - start + 1) * (size_t)skip;
  lean_object *arr = lean_alloc_array(count, count);
  for (size_t i = 0; i < count; i++)
    lean_array_set_core(arr, i, lean_box_uint64((uint64_t)syms[i]));
  XFree(syms);
  return lean_io_result_mk_ok(mk_prod(lean_box_uint32((uint32_t)start), mk_prod(lean_box_uint32((uint32_t)skip), arr)));
}

LEAN_EXPORT lean_obj_res x11_get_modifier_mapping(b_lean_obj_arg d) {
  XModifierKeymap *mm = XGetModifierMapping(as_dpy(d));
  if (!mm || mm->max_keypermod <= 0) {
    if (mm) XFreeModifiermap(mm);
    return lean_io_result_mk_ok(mk_prod(lean_box_uint32(0), lean_alloc_array(0, 0)));
  }
  size_t n = 8u * (size_t)mm->max_keypermod;
  lean_object *arr = lean_alloc_array(n, n);
  for (size_t i = 0; i < n; i++)
    lean_array_set_core(arr, i, lean_box((uint8_t)mm->modifiermap[i]));
  uint32_t mkpm = (uint32_t)mm->max_keypermod;
  XFreeModifiermap(mm);
  return lean_io_result_mk_ok(mk_prod(lean_box_uint32(mkpm), arr));
}

LEAN_EXPORT lean_obj_res x11_refresh_keyboard_mapping(b_lean_obj_arg d, uint64_t w, uint32_t req, uint32_t first, uint32_t count) {
  XMappingEvent ev;
  memset(&ev, 0, sizeof(ev));
  ev.type = MappingNotify;
  ev.display = as_dpy(d);
  ev.window = (Window)w;
  ev.request = (int)req;
  ev.first_keycode = (int)first;
  ev.count = (int)count;
  XRefreshKeyboardMapping(&ev);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_query_pointer(b_lean_obj_arg d, uint64_t root) {
  int rx = 0, ry = 0, wx = 0, wy = 0;
  unsigned int mask = 0;
  Window d1, d2;
  if (!XQueryPointer(as_dpy(d), (Window)root, &d1, &d2, &rx, &ry, &wx, &wy, &mask))
    return lean_io_result_mk_ok(mk_none());
  return lean_io_result_mk_ok(mk_some(mk_prod(lean_box_uint32((uint32_t)(int32_t)rx), lean_box_uint32((uint32_t)(int32_t)ry))));
}

LEAN_EXPORT lean_obj_res x11_query_tree(b_lean_obj_arg d, uint64_t root) {
  Window d1, d2, *wins = NULL;
  unsigned int num = 0;
  if (!XQueryTree(as_dpy(d), (Window)root, &d1, &d2, &wins, &num))
    return lean_io_result_mk_ok(lean_alloc_array(0, 0));
  lean_object *arr = lean_alloc_array(num, num);
  for (unsigned int i = 0; i < num; i++)
    lean_array_set_core(arr, i, lean_box_uint64((uint64_t)wins[i]));
  if (wins) XFree(wins);
  return lean_io_result_mk_ok(arr);
}

LEAN_EXPORT lean_obj_res x11_get_window_attributes(b_lean_obj_arg d, uint64_t win) {
  XWindowAttributes wa;
  if (!XGetWindowAttributes(as_dpy(d), (Window)win, &wa))
    return lean_io_result_mk_ok(mk_none());
  lean_object *arr = lean_alloc_array(7, 7);
  int32_t vals[7] = {wa.x, wa.y, wa.width, wa.height, wa.border_width, wa.override_redirect ? 1 : 0, wa.map_state};
  for (size_t i = 0; i < 7; i++)
    lean_array_set_core(arr, i, lean_box_uint32((uint32_t)vals[i]));
  return lean_io_result_mk_ok(mk_some(arr));
}

LEAN_EXPORT lean_obj_res x11_get_transient_for_hint(b_lean_obj_arg d, uint64_t win) {
  Window trans = None;
  if (!XGetTransientForHint(as_dpy(d), (Window)win, &trans) || trans == None)
    return lean_io_result_mk_ok(mk_none());
  return lean_io_result_mk_ok(mk_some(lean_box_uint64((uint64_t)trans)));
}

LEAN_EXPORT lean_obj_res x11_get_class_hint(b_lean_obj_arg d, uint64_t win) {
  XClassHint ch = {NULL, NULL};
  XGetClassHint(as_dpy(d), (Window)win, &ch);
  lean_object *cls = lean_mk_string(ch.res_class ? ch.res_class : "");
  lean_object *inst = lean_mk_string(ch.res_name ? ch.res_name : "");
  if (ch.res_class) XFree(ch.res_class);
  if (ch.res_name) XFree(ch.res_name);
  return lean_io_result_mk_ok(mk_prod(cls, inst));
}

LEAN_EXPORT lean_obj_res x11_get_wm_normal_hints(b_lean_obj_arg d, uint64_t win) {
  long msize = 0;
  XSizeHints sh;
  memset(&sh, 0, sizeof(sh));
  if (!XGetWMNormalHints(as_dpy(d), (Window)win, &sh, &msize))
    sh.flags = PSize;
  int32_t vals[13] = {
    (int32_t)sh.flags, sh.base_width, sh.base_height, sh.width_inc, sh.height_inc,
    sh.max_width, sh.max_height, sh.min_width, sh.min_height,
    sh.min_aspect.x, sh.min_aspect.y, sh.max_aspect.x, sh.max_aspect.y
  };
  lean_object *arr = lean_alloc_array(13, 13);
  for (size_t i = 0; i < 13; i++)
    lean_array_set_core(arr, i, lean_box_uint32((uint32_t)vals[i]));
  return lean_io_result_mk_ok(arr);
}

LEAN_EXPORT lean_obj_res x11_set_wm_normal_hints(
    b_lean_obj_arg d, uint64_t win, uint32_t flags, uint32_t minw, uint32_t minh, uint32_t maxw, uint32_t maxh) {
  XSizeHints sh;
  memset(&sh, 0, sizeof(sh));
  sh.flags = (long)flags;
  sh.min_width = (int)(int32_t)minw;
  sh.min_height = (int)(int32_t)minh;
  sh.max_width = (int)(int32_t)maxw;
  sh.max_height = (int)(int32_t)maxh;
  XSetWMNormalHints(as_dpy(d), (Window)win, &sh);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_get_wm_hints(b_lean_obj_arg d, uint64_t win) {
  XWMHints *wmh = XGetWMHints(as_dpy(d), (Window)win);
  if (!wmh)
    return lean_io_result_mk_ok(mk_none());
  uint64_t flags = (uint64_t)wmh->flags;
  uint8_t input = wmh->input ? 1 : 0;
  XFree(wmh);
  return lean_io_result_mk_ok(mk_some(mk_prod(lean_box_uint64(flags), lean_box(input))));
}

LEAN_EXPORT lean_obj_res x11_set_wm_hints_urgency(b_lean_obj_arg d, uint64_t win, uint8_t urg) {
  Display *dpy = as_dpy(d);
  XWMHints *wmh = XGetWMHints(dpy, (Window)win);
  if (!wmh)
    return ok_unit();
  wmh->flags = urg ? (wmh->flags | XUrgencyHint) : (wmh->flags & ~XUrgencyHint);
  XSetWMHints(dpy, (Window)win, wmh);
  XFree(wmh);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_get_wm_protocols(b_lean_obj_arg d, uint64_t win) {
  Atom *protocols = NULL;
  int n = 0;
  if (!XGetWMProtocols(as_dpy(d), (Window)win, &protocols, &n) || !protocols || n <= 0) {
    if (protocols) XFree(protocols);
    return lean_io_result_mk_ok(lean_alloc_array(0, 0));
  }
  lean_object *arr = lean_alloc_array((size_t)n, (size_t)n);
  for (int i = 0; i < n; i++)
    lean_array_set_core(arr, (size_t)i, lean_box_uint64((uint64_t)protocols[i]));
  XFree(protocols);
  return lean_io_result_mk_ok(arr);
}

LEAN_EXPORT lean_obj_res x11_get_property_u32(
    b_lean_obj_arg d, uint64_t win, uint64_t prop, uint64_t req, uint64_t long_len) {
  int format = 0;
  unsigned long nitems = 0, extra = 0;
  unsigned char *p = NULL;
  Atom da = None;
  if (XGetWindowProperty(as_dpy(d), (Window)win, (Atom)prop, 0L, (long)long_len, False,
                         (Atom)req, &da, &format, &nitems, &extra, &p) != Success || !p)
    return lean_io_result_mk_ok(lean_alloc_array(0, 0));
  size_t cnt = (format == 32) ? (size_t)nitems : 0;
  lean_object *arr = lean_alloc_array(cnt, cnt);
  for (size_t i = 0; i < cnt; i++)
    lean_array_set_core(arr, i, lean_box_uint64((uint64_t)((unsigned long *)p)[i]));
  XFree(p);
  return lean_io_result_mk_ok(arr);
}

LEAN_EXPORT lean_obj_res x11_get_text_prop(b_lean_obj_arg d, uint64_t win, uint64_t atom) {
  Display *dpy = as_dpy(d);
  char **list = NULL;
  int n = 0;
  int ok = 0;
  XTextProperty name = {0};
  char buf[256];
  buf[0] = '\0';
  if (!XGetTextProperty(dpy, (Window)win, &name, (Atom)atom) || !name.nitems || !name.value || name.format != 8) {
    if (name.value) XFree(name.value);
    return lean_io_result_mk_ok(mk_none());
  }
  if (name.encoding == XA_STRING) {
    strncpy(buf, (char *)name.value, sizeof(buf) - 1);
    ok = 1;
  } else if (XmbTextPropertyToTextList(dpy, &name, &list, &n) >= Success) {
    if (n > 0 && list && *list) {
      strncpy(buf, *list, sizeof(buf) - 1);
      ok = 1;
    }
    if (list) XFreeStringList(list);
  } else {
    Atom utf8 = XInternAtom(dpy, "UTF8_STRING", True);
    if (utf8 != None && name.encoding == utf8) {
      strncpy(buf, (char *)name.value, sizeof(buf) - 1);
      ok = 1;
    }
  }
  buf[sizeof(buf) - 1] = '\0';
  XFree(name.value);
  return lean_io_result_mk_ok(ok ? mk_some(lean_mk_string(buf)) : mk_none());
}

LEAN_EXPORT lean_obj_res x11_change_property_u32(
    b_lean_obj_arg d, uint64_t win, uint64_t prop, uint64_t type_atom, uint8_t append, b_lean_obj_arg vals) {
  size_t n = lean_array_size(vals);
  unsigned long *buf = (unsigned long *)calloc(n ? n : 1, sizeof(unsigned long));
  if (!buf)
    return ok_unit();
  for (size_t i = 0; i < n; i++)
    buf[i] = (unsigned long)lean_unbox_uint64(lean_array_get_core(vals, i));
  XChangeProperty(as_dpy(d), (Window)win, (Atom)prop, (Atom)type_atom, 32,
                  append ? PropModeAppend : PropModeReplace, (unsigned char *)buf, (int)n);
  free(buf);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_change_property_bytes(
    b_lean_obj_arg d, uint64_t win, uint64_t prop, uint64_t type_atom, uint8_t append, b_lean_obj_arg bytes) {
  XChangeProperty(as_dpy(d), (Window)win, (Atom)prop, (Atom)type_atom, 8,
                  append ? PropModeAppend : PropModeReplace, lean_sarray_cptr(bytes), (int)lean_sarray_size(bytes));
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_send_configure_event(
    b_lean_obj_arg d, uint64_t win, uint32_t x, uint32_t y, uint32_t w, uint32_t h, uint32_t bw) {
  XConfigureEvent ce = {
    .type = ConfigureNotify, .display = as_dpy(d), .event = (Window)win, .window = (Window)win,
    .x = (int)(int32_t)x, .y = (int)(int32_t)y, .width = (int)(int32_t)w, .height = (int)(int32_t)h,
    .border_width = (int)(int32_t)bw, .above = None, .override_redirect = False
  };
  XSendEvent(ce.display, (Window)win, False, StructureNotifyMask, (XEvent *)&ce);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_send_client_message(
    b_lean_obj_arg d, uint64_t win, uint64_t msg_type, uint64_t mask,
    uint64_t d0, uint64_t d1, uint64_t d2, uint64_t d3, uint64_t d4) {
  XEvent ev;
  memset(&ev, 0, sizeof(ev));
  ev.type = ClientMessage;
  ev.xclient.window = (Window)win;
  ev.xclient.message_type = (Atom)msg_type;
  ev.xclient.format = 32;
  ev.xclient.data.l[0] = (long)d0;
  ev.xclient.data.l[1] = (long)d1;
  ev.xclient.data.l[2] = (long)d2;
  ev.xclient.data.l[3] = (long)d3;
  ev.xclient.data.l[4] = (long)d4;
  XSendEvent(as_dpy(d), (Window)win, False, (long)mask, &ev);
  return ok_unit();
}

static lean_object *encode_xevent(XEvent *ev) {
  uint64_t f[12] = {0};
  f[0] = (uint64_t)(uint32_t)ev->type;
  f[1] = (uint64_t)ev->xany.window;
  switch (ev->type) {
  case ButtonPress:
  case ButtonRelease:
    f[2] = (uint64_t)(int64_t)ev->xbutton.x; f[3] = (uint64_t)(int64_t)ev->xbutton.y;
    f[4] = (uint64_t)ev->xbutton.button; f[5] = (uint64_t)ev->xbutton.state;
    break;
  case ClientMessage:
    f[2] = (uint64_t)ev->xclient.message_type; f[3] = (uint64_t)(int64_t)ev->xclient.format;
    for (int i = 0; i < 5; i++) f[4 + i] = (uint64_t)ev->xclient.data.l[i];
    break;
  case DestroyNotify:
    f[1] = (uint64_t)ev->xdestroywindow.window;
    break;
  case MapRequest:
    f[1] = (uint64_t)ev->xmaprequest.window;
    break;
  case ConfigureRequest:
    f[1] = (uint64_t)ev->xconfigurerequest.window;
    f[2] = (uint64_t)ev->xconfigurerequest.value_mask;
    f[4] = (uint64_t)(int64_t)ev->xconfigurerequest.width; f[5] = (uint64_t)(int64_t)ev->xconfigurerequest.height;
    f[6] = (uint64_t)(int64_t)ev->xconfigurerequest.border_width; f[7] = (uint64_t)ev->xconfigurerequest.above;
    f[8] = (uint64_t)(int64_t)ev->xconfigurerequest.detail;
    f[9] = (uint64_t)(int64_t)ev->xconfigurerequest.x; f[10] = (uint64_t)(int64_t)ev->xconfigurerequest.y;
    break;
  case ConfigureNotify:
    f[1] = (uint64_t)ev->xconfigure.window;
    f[2] = (uint64_t)(int64_t)ev->xconfigure.x; f[3] = (uint64_t)(int64_t)ev->xconfigure.y;
    f[4] = (uint64_t)(int64_t)ev->xconfigure.width; f[5] = (uint64_t)(int64_t)ev->xconfigure.height;
    break;
  case EnterNotify:
    f[2] = (uint64_t)(int64_t)ev->xcrossing.mode; f[3] = (uint64_t)(int64_t)ev->xcrossing.detail;
    break;
  case Expose:
    f[2] = (uint64_t)(int64_t)ev->xexpose.count;
    break;
  case KeyPress:
    f[2] = (uint64_t)ev->xkey.keycode; f[3] = (uint64_t)ev->xkey.state;
    break;
  case MappingNotify:
    f[2] = (uint64_t)(int64_t)ev->xmapping.request; f[3] = (uint64_t)(int64_t)ev->xmapping.first_keycode;
    f[4] = (uint64_t)(int64_t)ev->xmapping.count;
    break;
  case MotionNotify:
    f[2] = (uint64_t)(int64_t)ev->xmotion.x; f[3] = (uint64_t)(int64_t)ev->xmotion.y;
    f[4] = (uint64_t)(int64_t)ev->xmotion.x_root; f[5] = (uint64_t)(int64_t)ev->xmotion.y_root;
    f[6] = (uint64_t)ev->xmotion.time;
    break;
  case PropertyNotify:
    f[2] = (uint64_t)ev->xproperty.atom; f[3] = (uint64_t)(int64_t)ev->xproperty.state;
    break;
  case ResizeRequest:
    f[2] = (uint64_t)(int64_t)ev->xresizerequest.width; f[3] = (uint64_t)(int64_t)ev->xresizerequest.height;
    break;
  case UnmapNotify:
    f[1] = (uint64_t)ev->xunmap.window;
    f[2] = (uint64_t)(ev->xunmap.send_event ? 1 : 0);
    break;
  default:
    break;
  }
  lean_object *o = lean_alloc_ctor(0, 0, 12 * sizeof(uint64_t));
  for (unsigned i = 0; i < 12; i++)
    lean_ctor_set_uint64(o, i * sizeof(uint64_t), f[i]);
  return o;
}

LEAN_EXPORT lean_obj_res x11_next_event(b_lean_obj_arg d) {
  XEvent ev;
  return lean_io_result_mk_ok(XNextEvent(as_dpy(d), &ev) == 0 ? mk_some(encode_xevent(&ev)) : mk_none());
}

LEAN_EXPORT lean_obj_res x11_mask_event(b_lean_obj_arg d, uint64_t mask) {
  XEvent ev;
  XMaskEvent(as_dpy(d), (long)mask, &ev);
  return lean_io_result_mk_ok(encode_xevent(&ev));
}

LEAN_EXPORT lean_obj_res x11_drain_enter_notify(b_lean_obj_arg d) {
  XEvent ev;
  while (XCheckMaskEvent(as_dpy(d), EnterWindowMask, &ev))
    ;
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_xinerama_query_screens(b_lean_obj_arg d) {
#ifdef XINERAMA
  Display *dpy = as_dpy(d);
  if (!XineramaIsActive(dpy))
    return lean_io_result_mk_ok(mk_none());
  int nn = 0;
  XineramaScreenInfo *info = XineramaQueryScreens(dpy, &nn);
  if (!info || nn <= 0) {
    if (info) XFree(info);
    return lean_io_result_mk_ok(mk_none());
  }
  lean_object *arr = lean_alloc_array((size_t)nn, (size_t)nn);
  for (int i = 0; i < nn; i++)
    lean_array_set_core(arr, (size_t)i, mk_rect(info[i].x_org, info[i].y_org, info[i].width, info[i].height));
  XFree(info);
  return lean_io_result_mk_ok(mk_some(arr));
#else
  (void)d;
  return lean_io_result_mk_ok(mk_none());
#endif
}

/* =========================================================================
 * X11 / Xft / Fontconfig Drawing Primitives
 * ========================================================================= */

LEAN_EXPORT lean_obj_res x11_create_pixmap(b_lean_obj_arg d, uint32_t s, uint64_t root, uint32_t w, uint32_t h) {
  Display *dpy = as_dpy(d);
  return ok_u64((uint64_t)XCreatePixmap(dpy, (Drawable)root, w ? w : 1u, h ? h : 1u, (unsigned int)DefaultDepth(dpy, (int)s)));
}

LEAN_EXPORT lean_obj_res x11_create_gc(b_lean_obj_arg d, uint64_t root) {
  Display *dpy = as_dpy(d);
  GC gc = XCreateGC(dpy, (Drawable)root, 0, NULL);
  XSetLineAttributes(dpy, gc, 1, LineSolid, CapButt, JoinMiter);
  return ok_u64((uint64_t)gc);
}

LEAN_EXPORT lean_obj_res x11_fill_rectangle(b_lean_obj_arg d, uint64_t dr, uint64_t gc, uint32_t x, uint32_t y, uint32_t w, uint32_t h) {
  XFillRectangle(as_dpy(d), (Drawable)dr, (GC)gc, (int)(int32_t)x, (int)(int32_t)y, w, h);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_draw_rectangle(b_lean_obj_arg d, uint64_t dr, uint64_t gc, uint32_t x, uint32_t y, uint32_t w, uint32_t h) {
  XDrawRectangle(as_dpy(d), (Drawable)dr, (GC)gc, (int)(int32_t)x, (int)(int32_t)y, w, h);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_draw_polygon(b_lean_obj_arg d, uint64_t dr, uint64_t gc, b_lean_obj_arg coords, uint32_t shape, uint8_t filled) {
  int n = (int)(lean_array_size(coords) / 2);
  if (n <= 0) return ok_unit();
  XPoint *pts = (XPoint *)calloc((size_t)n, sizeof(XPoint));
  if (!pts) return ok_unit();
  for (int i = 0; i < n; i++) {
    pts[i].x = (short)(int32_t)lean_unbox_uint32(lean_array_get_core(coords, (size_t)(2 * i)));
    pts[i].y = (short)(int32_t)lean_unbox_uint32(lean_array_get_core(coords, (size_t)(2 * i + 1)));
  }
  if (filled) XFillPolygon(as_dpy(d), (Drawable)dr, (GC)gc, pts, n, (int)shape, CoordModeOrigin);
  else XDrawLines(as_dpy(d), (Drawable)dr, (GC)gc, pts, n, CoordModeOrigin);
  free(pts);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res x11_copy_area(b_lean_obj_arg d, uint64_t src, uint64_t dst, uint64_t gc, uint32_t sx, uint32_t sy, uint32_t w, uint32_t h, uint32_t dx, uint32_t dy) {
  XCopyArea(as_dpy(d), (Drawable)src, (Drawable)dst, (GC)gc, (int)(int32_t)sx, (int)(int32_t)sy, w, h, (int)(int32_t)dx, (int)(int32_t)dy);
  return ok_unit();
}

LEAN_EXPORT lean_obj_res xft_font_open_name(b_lean_obj_arg d, uint32_t s, b_lean_obj_arg name) {
  XftFont *f = XftFontOpenName(as_dpy(d), (int)s, lean_string_cstr(name));
  return lean_io_result_mk_ok(f ? mk_some(wrap_ptr(f)) : mk_none());
}

LEAN_EXPORT lean_obj_res xft_font_close(b_lean_obj_arg d, b_lean_obj_arg f_obj) {
  XftFont *f = (XftFont *)unwrap_ptr(f_obj);
  if (f) { XftFontClose(as_dpy(d), f); clear_ptr(f_obj); }
  return ok_unit();
}

LEAN_EXPORT lean_obj_res xft_font_metrics(b_lean_obj_arg f_obj) {
  XftFont *f = (XftFont *)unwrap_ptr(f_obj);
  if (!f) return lean_io_result_mk_ok(mk_prod(lean_box_uint32(0), lean_box_uint32(0)));
  return lean_io_result_mk_ok(mk_prod(lean_box_uint32((uint32_t)f->ascent), lean_box_uint32((uint32_t)f->descent)));
}

LEAN_EXPORT lean_obj_res xft_char_exists(b_lean_obj_arg d, b_lean_obj_arg f_obj, uint32_t cp) {
  XftFont *f = (XftFont *)unwrap_ptr(f_obj);
  return ok_bool(f ? XftCharExists(as_dpy(d), f, (FcChar32)cp) : 0);
}

LEAN_EXPORT lean_obj_res xft_text_extents_width(b_lean_obj_arg d, b_lean_obj_arg f_obj, b_lean_obj_arg bytes, uint32_t off, uint32_t len) {
  XftFont *f = (XftFont *)unwrap_ptr(f_obj);
  if (!f || (size_t)off + (size_t)len > lean_sarray_size(bytes)) return ok_u32(0);
  XGlyphInfo ext;
  XftTextExtentsUtf8(as_dpy(d), f, (const XftChar8 *)(lean_sarray_cptr(bytes) + off), (int)len, &ext);
  return ok_u32(ext.xOff > 0 ? (uint32_t)ext.xOff : 0u);
}

LEAN_EXPORT lean_obj_res fc_name_parse(b_lean_obj_arg name) {
  FcPattern *p = FcNameParse((const FcChar8 *)lean_string_cstr(name));
  return lean_io_result_mk_ok(p ? mk_some(wrap_ptr(p)) : mk_none());
}

LEAN_EXPORT lean_obj_res fc_pattern_destroy(b_lean_obj_arg p_obj) {
  FcPattern *p = (FcPattern *)unwrap_ptr(p_obj);
  if (p) { FcPatternDestroy(p); clear_ptr(p_obj); }
  return ok_unit();
}

LEAN_EXPORT lean_obj_res xft_match_fallback_font(b_lean_obj_arg d, uint32_t s, b_lean_obj_arg p_obj, uint32_t cp) {
  Display *dpy = as_dpy(d);
  FcPattern *base = (FcPattern *)unwrap_ptr(p_obj);
  if (!base) return lean_io_result_mk_ok(mk_none());
  FcCharSet *cs = FcCharSetCreate();
  if (!cs) return lean_io_result_mk_ok(mk_none());
  FcCharSetAddChar(cs, (FcChar32)cp);
  FcPattern *pat = FcPatternDuplicate(base);
  if (!pat) { FcCharSetDestroy(cs); return lean_io_result_mk_ok(mk_none()); }
  FcPatternAddCharSet(pat, FC_CHARSET, cs);
  FcPatternAddBool(pat, FC_SCALABLE, FcTrue);
  FcConfigSubstitute(NULL, pat, FcMatchPattern);
  FcDefaultSubstitute(pat);
  XftResult res;
  FcPattern *match = XftFontMatch(dpy, (int)s, pat, &res);
  FcCharSetDestroy(cs);
  FcPatternDestroy(pat);
  if (!match) return lean_io_result_mk_ok(mk_none());
  XftFont *xf = XftFontOpenPattern(dpy, match);
  if (!xf) { FcPatternDestroy(match); return lean_io_result_mk_ok(mk_none()); }
  return lean_io_result_mk_ok(mk_some(wrap_ptr(xf)));
}

LEAN_EXPORT lean_obj_res xft_color_alloc_name(b_lean_obj_arg d, uint32_t s, b_lean_obj_arg name) {
  Display *dpy = as_dpy(d);
  XftColor *clr = (XftColor *)calloc(1, sizeof(XftColor));
  if (!clr) return lean_io_result_mk_ok(mk_none());
  if (!XftColorAllocName(dpy, DefaultVisual(dpy, (int)s), DefaultColormap(dpy, (int)s), lean_string_cstr(name), clr)) {
    free(clr);
    return lean_io_result_mk_ok(mk_none());
  }
  clr->pixel |= 0xffUL << 24;
  return lean_io_result_mk_ok(mk_some(wrap_ptr(clr)));
}

LEAN_EXPORT lean_obj_res xft_color_free(b_lean_obj_arg d, uint32_t s, b_lean_obj_arg c_obj) {
  Display *dpy = as_dpy(d);
  XftColor *clr = (XftColor *)unwrap_ptr(c_obj);
  if (clr) { XftColorFree(dpy, DefaultVisual(dpy, (int)s), DefaultColormap(dpy, (int)s), clr); free(clr); clear_ptr(c_obj); }
  return ok_unit();
}

LEAN_EXPORT lean_obj_res xft_color_pixel(b_lean_obj_arg c_obj) {
  XftColor *clr = (XftColor *)unwrap_ptr(c_obj);
  return ok_u64(clr ? (uint64_t)clr->pixel : 0);
}

LEAN_EXPORT lean_obj_res xft_draw_create(b_lean_obj_arg d, uint32_t s, uint64_t dr) {
  Display *dpy = as_dpy(d);
  return lean_io_result_mk_ok(wrap_ptr(XftDrawCreate(dpy, (Drawable)dr, DefaultVisual(dpy, (int)s), DefaultColormap(dpy, (int)s))));
}

LEAN_EXPORT lean_obj_res xft_draw_destroy(b_lean_obj_arg dr_obj) {
  XftDraw *dr = (XftDraw *)unwrap_ptr(dr_obj);
  if (dr) { XftDrawDestroy(dr); clear_ptr(dr_obj); }
  return ok_unit();
}

LEAN_EXPORT lean_obj_res xft_draw_string_utf8(b_lean_obj_arg dr_obj, b_lean_obj_arg c_obj, b_lean_obj_arg f_obj, uint32_t x, uint32_t y, b_lean_obj_arg bytes, uint32_t off, uint32_t len) {
  XftDraw *dr = (XftDraw *)unwrap_ptr(dr_obj);
  XftColor *clr = (XftColor *)unwrap_ptr(c_obj);
  XftFont *f = (XftFont *)unwrap_ptr(f_obj);
  if (dr && clr && f && (size_t)off + (size_t)len <= lean_sarray_size(bytes))
    XftDrawStringUtf8(dr, clr, f, (int)(int32_t)x, (int)(int32_t)y, (const XftChar8 *)(lean_sarray_cptr(bytes) + off), (int)len);
  return ok_unit();
}
