import X11.Constants
import X11.Events

namespace X11

/-! Single opaque external handle type wrapped in distinct type-safe structs. -/

opaque RawPtrPointed : NonemptyType
def RawPtr : Type := RawPtrPointed.type
instance : Nonempty RawPtr := RawPtrPointed.property

structure Display where
  raw : RawPtr

structure XftFont where
  raw : RawPtr

structure FcPattern where
  raw : RawPtr

structure XftColor where
  raw : RawPtr

structure XftDraw where
  raw : RawPtr

/-! POSIX & System Primitives -/

@[extern "posix_set_locale_ctype"] opaque setLocaleCtype : IO Bool
@[extern "posix_setup_sigchld"] opaque setupSigchld : IO Unit
@[extern "posix_spawn_detached"] opaque spawnRawPtr (dpy : @& RawPtr) (argv : @& Array String) : IO Unit
@[extern "posix_spawn_wait"] opaque spawnWaitRawPtr (dpy : @& RawPtr) (argv : @& Array String) : IO Int32
@[extern "posix_is_executable"] opaque isExecutable (path : @& String) : IO Bool

def spawn (dpy : Display) (argv : Array String) : IO Unit :=
  spawnRawPtr dpy.raw argv

def spawnWait (dpy : Display) (argv : Array String) : IO Int32 :=
  spawnWaitRawPtr dpy.raw argv

/-! Error Handlers -/

@[extern "x11_set_error_handler_mode"] opaque setErrorHandlerMode (mode : UInt32) : IO Unit

/-! Display / Screen / Windows / Atoms -/

@[extern "x11_open_display"] opaque openDisplayRaw (name : @& String) : IO (Option RawPtr)
@[extern "x11_close_display"] opaque closeDisplayRaw (dpy : @& RawPtr) : IO Unit
@[extern "x11_supports_locale"] opaque supportsLocale : IO Bool
@[extern "x11_default_screen"] opaque defaultScreenRaw (dpy : @& RawPtr) : IO Int32
@[extern "x11_display_width"] opaque displayWidthRaw (dpy : @& RawPtr) (screen : Int32) : IO Int32
@[extern "x11_display_height"] opaque displayHeightRaw (dpy : @& RawPtr) (screen : Int32) : IO Int32
@[extern "x11_root_window"] opaque rootWindowRaw (dpy : @& RawPtr) (screen : Int32) : IO Window
@[extern "x11_sync"] opaque syncRaw (dpy : @& RawPtr) (discard : Bool) : IO Unit
@[extern "x11_intern_atom"] opaque internAtomRaw (dpy : @& RawPtr) (name : @& String) (onlyIfExists : Bool) : IO Atom

@[extern "x11_create_simple_window"]
opaque createSimpleWindowRaw (dpy : @& RawPtr) (parent : Window)
    (x y : Int32) (w h bw : UInt32) (border bg : Pixel) : IO Window

@[extern "x11_create_window"]
opaque createWindowRaw (dpy : @& RawPtr) (screen : Int32) (parent : Window)
    (x y : Int32) (w h : UInt32) (valueMask : UInt64)
    (overrideRedirect parentRelativeBg : Bool) (bgPixel eventMask : UInt64) : IO Window

@[extern "x11_change_window_attributes"]
opaque changeWindowAttributesRaw (dpy : @& RawPtr) (win : Window) (valueMask eventMask : UInt64)
    (cursor : Cursor) (overrideRedirect : Bool) (bgPixel : Pixel) : IO Unit

@[extern "x11_destroy_window"] opaque destroyWindowRaw (dpy : @& RawPtr) (win : Window) : IO Unit
@[extern "x11_map_window"] opaque mapWindowRaw (dpy : @& RawPtr) (win : Window) : IO Unit
@[extern "x11_map_raised"] opaque mapRaisedRaw (dpy : @& RawPtr) (win : Window) : IO Unit
@[extern "x11_map_subwindows"] opaque mapSubwindowsRaw (dpy : @& RawPtr) (win : Window) : IO Unit
@[extern "x11_unmap_window"] opaque unmapWindowRaw (dpy : @& RawPtr) (win : Window) : IO Unit
@[extern "x11_move_window"] opaque moveWindowRaw (dpy : @& RawPtr) (win : Window) (x y : Int32) : IO Unit
@[extern "x11_move_resize_window"] opaque moveResizeWindowRaw (dpy : @& RawPtr) (win : Window) (x y : Int32) (w h : UInt32) : IO Unit
@[extern "x11_raise_window"] opaque raiseWindowRaw (dpy : @& RawPtr) (win : Window) : IO Unit
@[extern "x11_configure_window"] opaque configureWindowRaw (dpy : @& RawPtr) (win : Window) (mask : UInt32) (x y w h bw : Int32) (sibling : Window) (stackMode : UInt32) : IO Unit
@[extern "x11_set_window_border"] opaque setWindowBorderRaw (dpy : @& RawPtr) (win : Window) (pixel : Pixel) : IO Unit
@[extern "x11_select_input"] opaque selectInputRaw (dpy : @& RawPtr) (win : Window) (mask : UInt64) : IO Unit
@[extern "x11_define_cursor"] opaque defineCursorRaw (dpy : @& RawPtr) (win : Window) (cursor : Cursor) : IO Unit
@[extern "x11_set_class_hint"] opaque setClassHintRaw (dpy : @& RawPtr) (win : Window) (resName resClass : @& String) : IO Unit
@[extern "x11_reparent_window"] opaque reparentWindowRaw (dpy : @& RawPtr) (win parent : Window) (x y : Int32) : IO Unit
@[extern "x11_add_to_save_set"] opaque addToSaveSetRaw (dpy : @& RawPtr) (win : Window) : IO Unit

@[extern "x11_grab_server"] opaque grabServerRaw (dpy : @& RawPtr) : IO Unit
@[extern "x11_ungrab_server"] opaque ungrabServerRaw (dpy : @& RawPtr) : IO Unit
@[extern "x11_set_close_down_destroy_all"] opaque setCloseDownDestroyAllRaw (dpy : @& RawPtr) : IO Unit
@[extern "x11_kill_client"] opaque killClientRaw (dpy : @& RawPtr) (win : Window) : IO Unit

@[extern "x11_grab_pointer"] opaque grabPointerRaw (dpy : @& RawPtr) (root : Window) (mask : UInt64) (cursor : Cursor) : IO Bool
@[extern "x11_ungrab_pointer"] opaque ungrabPointerRaw (dpy : @& RawPtr) : IO Unit
@[extern "x11_warp_pointer"] opaque warpPointerRaw (dpy : @& RawPtr) (dst : Window) (x y : Int32) : IO Unit
@[extern "x11_allow_events_replay_pointer"] opaque allowEventsReplayPointerRaw (dpy : @& RawPtr) : IO Unit

@[extern "x11_grab_button"] opaque grabButtonRaw (dpy : @& RawPtr) (button modifiers : UInt32) (win : Window) (eventMask : UInt32) (pointerAsync : Bool) : IO Unit
@[extern "x11_ungrab_button"] opaque ungrabButtonRaw (dpy : @& RawPtr) (button modifiers : UInt32) (win : Window) : IO Unit
@[extern "x11_grab_key"] opaque grabKeyRaw (dpy : @& RawPtr) (keycode modifiers : UInt32) (win : Window) : IO Unit
@[extern "x11_ungrab_key"] opaque ungrabKeyRaw (dpy : @& RawPtr) (keycode modifiers : UInt32) (win : Window) : IO Unit

@[extern "x11_get_keyboard_mapping"] opaque getKeyboardMappingRaw (dpy : @& RawPtr) : IO (UInt32 × UInt32 × Array KeySym)
@[extern "x11_get_modifier_mapping"] opaque getModifierMappingRaw (dpy : @& RawPtr) : IO (UInt32 × Array UInt8)
@[extern "x11_keysym_to_keycode"] opaque keysymToKeycodeRaw (dpy : @& RawPtr) (ks : KeySym) : IO UInt32
@[extern "x11_keycode_to_keysym"] opaque keycodeToKeysymRaw (dpy : @& RawPtr) (keycode idx : UInt32) : IO KeySym
@[extern "x11_refresh_keyboard_mapping"] opaque refreshKeyboardMappingRaw (dpy : @& RawPtr) (win : Window) (request firstKeycode count : UInt32) : IO Unit

@[extern "x11_set_input_focus"] opaque setInputFocusRaw (dpy : @& RawPtr) (win : Window) : IO Unit
@[extern "x11_query_pointer"] opaque queryPointerRaw (dpy : @& RawPtr) (root : Window) : IO (Option (Int32 × Int32))
@[extern "x11_query_tree"] opaque queryTreeRaw (dpy : @& RawPtr) (root : Window) : IO (Array Window)

@[extern "x11_get_window_attributes"] opaque getWindowAttributesRaw (dpy : @& RawPtr) (win : Window) : IO (Option (Array Int32))
@[extern "x11_get_transient_for_hint"] opaque getTransientForHintRaw (dpy : @& RawPtr) (win : Window) : IO (Option Window)
@[extern "x11_get_class_hint"] opaque getClassHintRaw (dpy : @& RawPtr) (win : Window) : IO (String × String)
@[extern "x11_get_wm_normal_hints"] opaque getWMNormalHintsRaw (dpy : @& RawPtr) (win : Window) : IO (Array Int32)
@[extern "x11_set_wm_normal_hints"] opaque setWMNormalHintsRaw (dpy : @& RawPtr) (win : Window) (flags : UInt32) (minw minh maxw maxh : Int32) : IO Unit
@[extern "x11_store_name"] opaque storeNameRaw (dpy : @& RawPtr) (win : Window) (name : @& String) : IO Unit
@[extern "x11_set_transient_for_hint"] opaque setTransientForHintRaw (dpy : @& RawPtr) (win propWin : Window) : IO Unit
@[extern "x11_get_wm_hints"] opaque getWMHintsRaw (dpy : @& RawPtr) (win : Window) : IO (Option (UInt64 × Bool))
@[extern "x11_set_wm_hints_urgency"] opaque setWMHintsUrgencyRaw (dpy : @& RawPtr) (win : Window) (urg : Bool) : IO Unit
@[extern "x11_get_wm_protocols"] opaque getWMProtocolsRaw (dpy : @& RawPtr) (win : Window) : IO (Array Atom)
@[extern "x11_get_property_u32"] opaque getPropertyU32Raw (dpy : @& RawPtr) (win : Window) (prop req : Atom) (longLen : UInt64) : IO (Array UInt64)
@[extern "x11_get_text_prop"] opaque getTextPropRaw (dpy : @& RawPtr) (win : Window) (atom : Atom) : IO (Option String)

@[extern "x11_change_property_u32"] opaque changePropertyU32Raw (dpy : @& RawPtr) (win : Window) (prop typeAtom : Atom) (append : Bool) (vals : @& Array UInt64) : IO Unit
@[extern "x11_change_property_bytes"] opaque changePropertyBytesRaw (dpy : @& RawPtr) (win : Window) (prop typeAtom : Atom) (append : Bool) (bytes : @& ByteArray) : IO Unit
@[extern "x11_delete_property"] opaque deletePropertyRaw (dpy : @& RawPtr) (win : Window) (prop : Atom) : IO Unit

@[extern "x11_send_configure_event"] opaque sendConfigureEventRaw (dpy : @& RawPtr) (win : Window) (x y w h bw : Int32) : IO Unit
@[extern "x11_send_client_message"] opaque sendClientMessageRaw (dpy : @& RawPtr) (win : Window) (msgType : Atom) (mask : UInt64) (d0 d1 d2 d3 d4 : UInt64) : IO Unit
@[extern "x11_set_selection_owner"] opaque setSelectionOwnerRaw (dpy : @& RawPtr) (sel : Atom) (win : Window) : IO Unit
@[extern "x11_get_selection_owner"] opaque getSelectionOwnerRaw (dpy : @& RawPtr) (sel : Atom) : IO Window

@[extern "x11_next_event"] opaque nextEventRaw (dpy : @& RawPtr) : IO (Option RawXEvent)
@[extern "x11_mask_event"] opaque maskEventRaw (dpy : @& RawPtr) (mask : UInt64) : IO RawXEvent
@[extern "x11_drain_enter_notify"] opaque drainEnterNotifyRaw (dpy : @& RawPtr) : IO Unit
@[extern "x11_xinerama_query_screens"] opaque xineramaQueryScreensRaw (dpy : @& RawPtr) : IO (Option (Array RawRect))

/-! Drawing Primitives -/

@[extern "x11_create_pixmap"] opaque createPixmapRaw (dpy : @& RawPtr) (screen : Int32) (root : Window) (w h : UInt32) : IO Drawable
@[extern "x11_free_pixmap"] opaque freePixmapRaw (dpy : @& RawPtr) (pm : Drawable) : IO Unit
@[extern "x11_create_gc"] opaque createGCRaw (dpy : @& RawPtr) (root : Window) : IO GC
@[extern "x11_free_gc"] opaque freeGCRaw (dpy : @& RawPtr) (gc : GC) : IO Unit
@[extern "x11_set_foreground"] opaque setForegroundRaw (dpy : @& RawPtr) (gc : GC) (pixel : Pixel) : IO Unit
@[extern "x11_fill_rectangle"] opaque fillRectangleRaw (dpy : @& RawPtr) (d : Drawable) (gc : GC) (x y : Int32) (w h : UInt32) : IO Unit
@[extern "x11_draw_rectangle"] opaque drawRectangleRaw (dpy : @& RawPtr) (d : Drawable) (gc : GC) (x y : Int32) (w h : UInt32) : IO Unit
@[extern "x11_draw_polygon"] opaque drawPolygonRawPtr (dpy : @& RawPtr) (d : Drawable) (gc : GC) (coords : @& Array Int32) (shape : UInt32) (filled : Bool) : IO Unit
@[extern "x11_copy_area"] opaque copyAreaRaw (dpy : @& RawPtr) (src dst : Drawable) (gc : GC) (sx sy : Int32) (w h : UInt32) (dx dy : Int32) : IO Unit
@[extern "x11_create_font_cursor"] opaque createFontCursorRaw (dpy : @& RawPtr) (shape : UInt32) : IO Cursor
@[extern "x11_free_cursor"] opaque freeCursorRaw (dpy : @& RawPtr) (cursor : Cursor) : IO Unit

@[extern "xft_font_open_name"] opaque xftFontOpenNameRaw (dpy : @& RawPtr) (screen : Int32) (name : @& String) : IO (Option RawPtr)
@[extern "xft_font_close"] opaque xftFontCloseRaw (dpy : @& RawPtr) (font : @& RawPtr) : IO Unit
@[extern "xft_font_metrics"] opaque xftFontMetricsRaw (font : @& RawPtr) : IO (Int32 × Int32)
@[extern "xft_char_exists"] opaque xftCharExistsRaw (dpy : @& RawPtr) (font : @& RawPtr) (codepoint : UInt32) : IO Bool
@[extern "xft_text_extents_width"] opaque xftTextExtentsWidthRaw (dpy : @& RawPtr) (font : @& RawPtr) (bytes : @& ByteArray) (offset len : UInt32) : IO UInt32

@[extern "fc_name_parse"] opaque fcNameParseRaw (name : @& String) : IO (Option RawPtr)
@[extern "fc_pattern_destroy"] opaque fcPatternDestroyRaw (pat : @& RawPtr) : IO Unit
@[extern "xft_match_fallback_font"] opaque xftMatchFallbackFontRaw (dpy : @& RawPtr) (screen : Int32) (pat : @& RawPtr) (codepoint : UInt32) : IO (Option RawPtr)

@[extern "xft_color_alloc_name"] opaque xftColorAllocNameRaw (dpy : @& RawPtr) (screen : Int32) (name : @& String) : IO (Option RawPtr)
@[extern "xft_color_free"] opaque xftColorFreeRaw (dpy : @& RawPtr) (screen : Int32) (clr : @& RawPtr) : IO Unit
@[extern "xft_color_pixel"] opaque xftColorPixelRaw (clr : @& RawPtr) : IO Pixel

@[extern "xft_draw_create"] opaque xftDrawCreateRaw (dpy : @& RawPtr) (screen : Int32) (drawable : Drawable) : IO RawPtr
@[extern "xft_draw_destroy"] opaque xftDrawDestroyRaw (draw : @& RawPtr) : IO Unit
@[extern "xft_draw_string_utf8"] opaque xftDrawStringUtf8Raw (draw : @& RawPtr) (clr : @& RawPtr) (font : @& RawPtr) (x y : Int32) (bytes : @& ByteArray) (offset len : UInt32) : IO Unit

/-! Type-Safe High-Level Lean API (Zero `!` panics) -/

structure WindowAttributes where
  x : Int
  y : Int
  width : Int
  height : Int
  borderWidth : Int
  overrideRedirect : Bool
  mapState : Int
  deriving Repr

structure WMNormalHints where
  flags : UInt32
  basew : Int
  baseh : Int
  incw : Int
  inch : Int
  maxw : Int
  maxh : Int
  minw : Int
  minh : Int
  minAspectX : Int
  minAspectY : Int
  maxAspectX : Int
  maxAspectY : Int
  deriving Repr

def openDisplay (name : String := "") : IO (Option Display) := do
  return (← openDisplayRaw name).map Display.mk

def closeDisplay (dpy : Display) : IO Unit := closeDisplayRaw dpy.raw
def defaultScreen (dpy : Display) : IO Int32 := defaultScreenRaw dpy.raw
def displayWidth (dpy : Display) (screen : Int32) : IO Int32 := displayWidthRaw dpy.raw screen
def displayHeight (dpy : Display) (screen : Int32) : IO Int32 := displayHeightRaw dpy.raw screen
def rootWindow (dpy : Display) (screen : Int32) : IO Window := rootWindowRaw dpy.raw screen
def sync (dpy : Display) (discard : Bool) : IO Unit := syncRaw dpy.raw discard
def internAtom (dpy : Display) (name : String) (onlyIfExists : Bool := false) : IO Atom :=
  internAtomRaw dpy.raw name onlyIfExists

def createSimpleWindow (dpy : Display) (parent : Window)
    (x y : Int32) (w h bw : UInt32) (border bg : Pixel) : IO Window :=
  createSimpleWindowRaw dpy.raw parent x y w h bw border bg

def createBarWindow (dpy : Display) (screen : Int32) (root : Window)
    (x y : Int32) (w h : UInt32) : IO Window :=
  let mask := CWOverrideRedirect ||| CWBackPixmap ||| CWEventMask
  createWindowRaw dpy.raw screen root x y w h mask true true 0 (ButtonPressMask ||| ExposureMask)

def destroyWindow (dpy : Display) (win : Window) : IO Unit := destroyWindowRaw dpy.raw win
def mapWindow (dpy : Display) (win : Window) : IO Unit := mapWindowRaw dpy.raw win
def mapRaised (dpy : Display) (win : Window) : IO Unit := mapRaisedRaw dpy.raw win
def mapSubwindows (dpy : Display) (win : Window) : IO Unit := mapSubwindowsRaw dpy.raw win
def unmapWindow (dpy : Display) (win : Window) : IO Unit := unmapWindowRaw dpy.raw win
def moveWindow (dpy : Display) (win : Window) (x y : Int32) : IO Unit := moveWindowRaw dpy.raw win x y
def moveResizeWindow (dpy : Display) (win : Window) (x y : Int32) (w h : UInt32) : IO Unit :=
  moveResizeWindowRaw dpy.raw win x y w h
def raiseWindow (dpy : Display) (win : Window) : IO Unit := raiseWindowRaw dpy.raw win
def configureWindow (dpy : Display) (win : Window) (mask : UInt32)
    (x y w h bw : Int32) (sibling : Window) (stackMode : UInt32) : IO Unit :=
  configureWindowRaw dpy.raw win mask x y w h bw sibling stackMode

def setWindowBorder (dpy : Display) (win : Window) (pixel : Pixel) : IO Unit :=
  setWindowBorderRaw dpy.raw win pixel
def changeWindowRootAttrs (dpy : Display) (win : Window) (eventMask : UInt64) (cursor : Cursor) : IO Unit :=
  changeWindowAttributesRaw dpy.raw win (CWEventMask ||| CWCursor) eventMask cursor false 0
def changeWindowBackPixel (dpy : Display) (win : Window) (pixel : Pixel) : IO Unit :=
  changeWindowAttributesRaw dpy.raw win CWBackPixel 0 0 false pixel
def changeWindowSystrayAttrs (dpy : Display) (win : Window) (eventMask : UInt64)
    (overrideRedirect : Bool) (bgPixel : Pixel) : IO Unit :=
  changeWindowAttributesRaw dpy.raw win (CWEventMask ||| CWOverrideRedirect ||| CWBackPixel)
    eventMask 0 overrideRedirect bgPixel

def selectInput (dpy : Display) (win : Window) (mask : UInt64) : IO Unit := selectInputRaw dpy.raw win mask
def defineCursor (dpy : Display) (win : Window) (cursor : Cursor) : IO Unit := defineCursorRaw dpy.raw win cursor
def setClassHint (dpy : Display) (win : Window) (resName resClass : String) : IO Unit :=
  setClassHintRaw dpy.raw win resName resClass
def reparentWindow (dpy : Display) (win parent : Window) (x y : Int32) : IO Unit :=
  reparentWindowRaw dpy.raw win parent x y
def addToSaveSet (dpy : Display) (win : Window) : IO Unit := addToSaveSetRaw dpy.raw win

def grabServer (dpy : Display) : IO Unit := grabServerRaw dpy.raw
def ungrabServer (dpy : Display) : IO Unit := ungrabServerRaw dpy.raw
def setCloseDownDestroyAll (dpy : Display) : IO Unit := setCloseDownDestroyAllRaw dpy.raw
def killClient (dpy : Display) (win : Window) : IO Unit := killClientRaw dpy.raw win

def grabPointer (dpy : Display) (root : Window) (mask : UInt64) (cursor : Cursor) : IO Bool :=
  grabPointerRaw dpy.raw root mask cursor
def ungrabPointer (dpy : Display) : IO Unit := ungrabPointerRaw dpy.raw
def warpPointer (dpy : Display) (dst : Window) (x y : Int32) : IO Unit := warpPointerRaw dpy.raw dst x y
def allowEventsReplayPointer (dpy : Display) : IO Unit := allowEventsReplayPointerRaw dpy.raw

def grabButton (dpy : Display) (button modifiers : UInt32) (win : Window)
    (eventMask : UInt32) (pointerAsync : Bool) : IO Unit :=
  grabButtonRaw dpy.raw button modifiers win eventMask pointerAsync
def ungrabButton (dpy : Display) (button modifiers : UInt32) (win : Window) : IO Unit :=
  ungrabButtonRaw dpy.raw button modifiers win
def grabKey (dpy : Display) (keycode modifiers : UInt32) (win : Window) : IO Unit :=
  grabKeyRaw dpy.raw keycode modifiers win
def ungrabKey (dpy : Display) (keycode modifiers : UInt32) (win : Window) : IO Unit :=
  ungrabKeyRaw dpy.raw keycode modifiers win

def getKeyboardMapping (dpy : Display) : IO (UInt32 × UInt32 × Array KeySym) :=
  getKeyboardMappingRaw dpy.raw
def getModifierMapping (dpy : Display) : IO (UInt32 × Array UInt8) :=
  getModifierMappingRaw dpy.raw
def keysymToKeycode (dpy : Display) (ks : KeySym) : IO UInt32 :=
  keysymToKeycodeRaw dpy.raw ks
def keycodeToKeysym (dpy : Display) (keycode idx : UInt32) : IO KeySym :=
  keycodeToKeysymRaw dpy.raw keycode idx
def refreshKeyboardMapping (dpy : Display) (win : Window) (request firstKeycode count : UInt32) : IO Unit :=
  refreshKeyboardMappingRaw dpy.raw win request firstKeycode count

def setInputFocus (dpy : Display) (win : Window) : IO Unit := setInputFocusRaw dpy.raw win
def queryPointer (dpy : Display) (root : Window) : IO (Option (Int32 × Int32)) := queryPointerRaw dpy.raw root
def queryTree (dpy : Display) (root : Window) : IO (Array Window) := queryTreeRaw dpy.raw root
def getTransientForHint (dpy : Display) (win : Window) : IO (Option Window) := getTransientForHintRaw dpy.raw win
def getClassHint (dpy : Display) (win : Window) : IO (String × String) := getClassHintRaw dpy.raw win
def setWMNormalHintsFixed (dpy : Display) (win : Window) (w h : Int32) : IO Unit :=
  setWMNormalHintsRaw dpy.raw win (PMinSize ||| PMaxSize) w h w h
def storeName (dpy : Display) (win : Window) (name : String) : IO Unit := storeNameRaw dpy.raw win name
def setTransientForHint (dpy : Display) (win propWin : Window) : IO Unit :=
  setTransientForHintRaw dpy.raw win propWin
def getWMHints (dpy : Display) (win : Window) : IO (Option (UInt64 × Bool)) := getWMHintsRaw dpy.raw win
def setWMHintsUrgency (dpy : Display) (win : Window) (urg : Bool) : IO Unit :=
  setWMHintsUrgencyRaw dpy.raw win urg
def getWMProtocols (dpy : Display) (win : Window) : IO (Array Atom) := getWMProtocolsRaw dpy.raw win

def getAtomProp (dpy : Display) (win : Window) (prop req : Atom) (isXembedInfo : Bool := false) : IO Atom := do
  let longLen : UInt64 := if isXembedInfo then 2 else 1
  let vals ← getPropertyU32Raw dpy.raw win prop req longLen
  if isXembedInfo then return vals.getD 1 0 else return vals.getD 0 0

def getXembedInfoFlags (dpy : Display) (win : Window) (xembedInfoAtom : Atom) : IO (Option UInt64) := do
  let vals ← getPropertyU32Raw dpy.raw win xembedInfoAtom xembedInfoAtom 2
  return vals[1]?

def getState (dpy : Display) (win : Window) (wmStateAtom : Atom) : IO Int := do
  let vals ← getPropertyU32Raw dpy.raw win wmStateAtom wmStateAtom 2
  match vals[0]? with
  | some v => return u64ToInt32 v
  | none => return -1

def getTextProp (dpy : Display) (win : Window) (atom : Atom) : IO (Option String) :=
  getTextPropRaw dpy.raw win atom

def changePropAtoms (dpy : Display) (win : Window) (prop : Atom) (append : Bool) (atoms : Array Atom) : IO Unit :=
  changePropertyU32Raw dpy.raw win prop XA_ATOM append atoms
def changePropWindow (dpy : Display) (win : Window) (prop : Atom) (append : Bool) (val : Window) : IO Unit :=
  changePropertyU32Raw dpy.raw win prop XA_WINDOW append #[val]
def changePropCardinal (dpy : Display) (win : Window) (prop : Atom) (val : UInt64) : IO Unit :=
  changePropertyU32Raw dpy.raw win prop XA_CARDINAL false #[val]
def changePropString (dpy : Display) (win : Window) (prop typeAtom : Atom) (val : String) : IO Unit :=
  changePropertyBytesRaw dpy.raw win prop typeAtom false val.toUTF8
def changePropWMState (dpy : Display) (win : Window) (wmStateAtom : Atom) (state : UInt64) : IO Unit :=
  changePropertyU32Raw dpy.raw win wmStateAtom wmStateAtom false #[state, 0]
def deleteProperty (dpy : Display) (win : Window) (prop : Atom) : IO Unit := deletePropertyRaw dpy.raw win prop

def sendConfigureEvent (dpy : Display) (win : Window) (x y w h bw : Int32) : IO Unit :=
  sendConfigureEventRaw dpy.raw win x y w h bw
def sendClientMessage (dpy : Display) (win : Window) (msgType : Atom) (mask : UInt64)
    (d0 d1 d2 d3 d4 : UInt64) : IO Unit :=
  sendClientMessageRaw dpy.raw win msgType mask d0 d1 d2 d3 d4
def setSelectionOwner (dpy : Display) (sel : Atom) (win : Window) : IO Unit :=
  setSelectionOwnerRaw dpy.raw sel win
def getSelectionOwner (dpy : Display) (sel : Atom) : IO Window :=
  getSelectionOwnerRaw dpy.raw sel

def getWindowAttributes (dpy : Display) (win : Window) : IO (Option WindowAttributes) := do
  match ← getWindowAttributesRaw dpy.raw win with
  | none => return none
  | some a =>
    if a.size < 7 then return none
    return some {
      x := (a.getD 0 0).toInt
      y := (a.getD 1 0).toInt
      width := (a.getD 2 0).toInt
      height := (a.getD 3 0).toInt
      borderWidth := (a.getD 4 0).toInt
      overrideRedirect := a.getD 5 0 != 0
      mapState := (a.getD 6 0).toInt
    }

def getWMNormalHints (dpy : Display) (win : Window) : IO WMNormalHints := do
  let a ← getWMNormalHintsRaw dpy.raw win
  return {
    flags := (a.getD 0 0).toUInt32
    basew := (a.getD 1 0).toInt
    baseh := (a.getD 2 0).toInt
    incw := (a.getD 3 0).toInt
    inch := (a.getD 4 0).toInt
    maxw := (a.getD 5 0).toInt
    maxh := (a.getD 6 0).toInt
    minw := (a.getD 7 0).toInt
    minh := (a.getD 8 0).toInt
    minAspectX := (a.getD 9 0).toInt
    minAspectY := (a.getD 10 0).toInt
    maxAspectX := (a.getD 11 0).toInt
    maxAspectY := (a.getD 12 0).toInt
  }

def nextEvent (dpy : Display) : IO (Option XEvent) := do
  return (← nextEventRaw dpy.raw).map decodeRawXEvent

def maskEvent (dpy : Display) (mask : UInt64) : IO XEvent := do
  return decodeRawXEvent (← maskEventRaw dpy.raw mask)

def drainEnterNotify (dpy : Display) : IO Unit := drainEnterNotifyRaw dpy.raw
def xineramaQueryScreens (dpy : Display) : IO (Option (Array RawRect)) := xineramaQueryScreensRaw dpy.raw

def createPixmap (dpy : Display) (screen : Int32) (root : Window) (w h : UInt32) : IO Drawable :=
  createPixmapRaw dpy.raw screen root w h
def freePixmap (dpy : Display) (pm : Drawable) : IO Unit := freePixmapRaw dpy.raw pm
def createGC (dpy : Display) (root : Window) : IO GC := createGCRaw dpy.raw root
def freeGC (dpy : Display) (gc : GC) : IO Unit := freeGCRaw dpy.raw gc
def setForeground (dpy : Display) (gc : GC) (pixel : Pixel) : IO Unit := setForegroundRaw dpy.raw gc pixel
def fillRectangle (dpy : Display) (d : Drawable) (gc : GC) (x y : Int32) (w h : UInt32) : IO Unit :=
  fillRectangleRaw dpy.raw d gc x y w h
def drawRectangle (dpy : Display) (d : Drawable) (gc : GC) (x y : Int32) (w h : UInt32) : IO Unit :=
  drawRectangleRaw dpy.raw d gc x y w h
def drawPolygonRaw (dpy : Display) (d : Drawable) (gc : GC) (coords : Array Int32) (shape : UInt32) (filled : Bool) : IO Unit :=
  drawPolygonRawPtr dpy.raw d gc coords shape filled
def copyArea (dpy : Display) (src dst : Drawable) (gc : GC) (sx sy : Int32) (w h : UInt32) (dx dy : Int32) : IO Unit :=
  copyAreaRaw dpy.raw src dst gc sx sy w h dx dy
def createFontCursor (dpy : Display) (shape : UInt32) : IO Cursor := createFontCursorRaw dpy.raw shape
def freeCursor (dpy : Display) (cursor : Cursor) : IO Unit := freeCursorRaw dpy.raw cursor

def xftFontOpenName (dpy : Display) (screen : Int32) (name : String) : IO (Option XftFont) := do
  return (← xftFontOpenNameRaw dpy.raw screen name).map XftFont.mk
def xftFontClose (dpy : Display) (font : XftFont) : IO Unit := xftFontCloseRaw dpy.raw font.raw
def xftFontMetrics (font : XftFont) : IO (Int32 × Int32) := xftFontMetricsRaw font.raw
def xftCharExists (dpy : Display) (font : XftFont) (codepoint : UInt32) : IO Bool :=
  xftCharExistsRaw dpy.raw font.raw codepoint
def xftTextExtentsWidth (dpy : Display) (font : XftFont) (bytes : ByteArray) (offset len : UInt32) : IO UInt32 :=
  xftTextExtentsWidthRaw dpy.raw font.raw bytes offset len

def fcNameParse (name : String) : IO (Option FcPattern) := do
  return (← fcNameParseRaw name).map FcPattern.mk
def fcPatternDestroy (pat : FcPattern) : IO Unit := fcPatternDestroyRaw pat.raw
def xftMatchFallbackFont (dpy : Display) (screen : Int32) (pat : FcPattern) (codepoint : UInt32) : IO (Option XftFont) := do
  return (← xftMatchFallbackFontRaw dpy.raw screen pat.raw codepoint).map XftFont.mk

def xftColorAllocName (dpy : Display) (screen : Int32) (name : String) : IO (Option XftColor) := do
  return (← xftColorAllocNameRaw dpy.raw screen name).map XftColor.mk
def xftColorFree (dpy : Display) (screen : Int32) (clr : XftColor) : IO Unit := xftColorFreeRaw dpy.raw screen clr.raw
def xftColorPixel (clr : XftColor) : IO Pixel := xftColorPixelRaw clr.raw

def xftDrawCreate (dpy : Display) (screen : Int32) (drawable : Drawable) : IO XftDraw := do
  return XftDraw.mk (← xftDrawCreateRaw dpy.raw screen drawable)
def xftDrawDestroy (draw : XftDraw) : IO Unit := xftDrawDestroyRaw draw.raw
def xftDrawStringUtf8 (draw : XftDraw) (clr : XftColor) (font : XftFont) (x y : Int32)
    (bytes : ByteArray) (offset len : UInt32) : IO Unit :=
  xftDrawStringUtf8Raw draw.raw clr.raw font.raw x y bytes offset len

end X11
