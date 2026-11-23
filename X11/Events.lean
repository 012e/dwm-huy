import X11.Constants

namespace X11

structure RawRect where
  x : Int32
  y : Int32
  w : Int32
  h : Int32
  deriving BEq, Repr, Inhabited

structure RawXEvent where
  evType : UInt64
  window : UInt64
  u0 : UInt64
  u1 : UInt64
  u2 : UInt64
  u3 : UInt64
  u4 : UInt64
  u5 : UInt64
  u6 : UInt64
  u7 : UInt64
  u8 : UInt64
  u9 : UInt64

inductive XEvent where
  | buttonPress (win : Window) (x y : Int) (button state : UInt32)
  | buttonRelease (win : Window) (x y : Int) (button state : UInt32)
  | clientMessage (win : Window) (messageType : Atom) (format : Int)
      (d0 d1 d2 d3 d4 : UInt64)
  | configureRequest (win : Window) (valueMask : UInt32) (x y w h bw : Int)
      (above : Window) (detail : Int)
  | configureNotify (win : Window) (x y w h : Int)
  | destroyNotify (win : Window)
  | enterNotify (win : Window) (mode detail : Int)
  | expose (win : Window) (count : Int)
  | focusIn (win : Window)
  | keyPress (win : Window) (keycode state : UInt32)
  | mappingNotify (win : Window) (request firstKeycode count : Int)
  | mapRequest (win : Window)
  | motionNotify (win : Window) (x y xRoot yRoot : Int) (time : Time)
  | propertyNotify (win : Window) (atom : Atom) (state : Int)
  | resizeRequest (win : Window) (w h : Int)
  | unmapNotify (win : Window) (sendEvent : Bool)
  | other (evType : UInt32) (win : Window)

def u64ToInt32 (v : UInt64) : Int :=
  let i : Int32 := Int32.ofInt (Int.ofNat v.toUInt32.toNat)
  i.toInt

def decodeRawXEvent (r : RawXEvent) : XEvent :=
  let t := r.evType.toUInt32
  if t == ButtonPress then
    .buttonPress r.window (u64ToInt32 r.u0) (u64ToInt32 r.u1) r.u2.toUInt32 r.u3.toUInt32
  else if t == ButtonRelease then
    .buttonRelease r.window (u64ToInt32 r.u0) (u64ToInt32 r.u1) r.u2.toUInt32 r.u3.toUInt32
  else if t == ClientMessage then
    .clientMessage r.window r.u0 (u64ToInt32 r.u1) r.u2 r.u3 r.u4 r.u5 r.u6
  else if t == ConfigureRequest then
    .configureRequest r.window r.u0.toUInt32 (u64ToInt32 r.u7) (u64ToInt32 r.u8)
      (u64ToInt32 r.u2) (u64ToInt32 r.u3) (u64ToInt32 r.u4) r.u5 (u64ToInt32 r.u6)
  else if t == ConfigureNotify then
    .configureNotify r.window (u64ToInt32 r.u0) (u64ToInt32 r.u1)
      (u64ToInt32 r.u2) (u64ToInt32 r.u3)
  else if t == DestroyNotify then
    .destroyNotify r.window
  else if t == EnterNotify then
    .enterNotify r.window (u64ToInt32 r.u0) (u64ToInt32 r.u1)
  else if t == Expose then
    .expose r.window (u64ToInt32 r.u0)
  else if t == FocusIn then
    .focusIn r.window
  else if t == KeyPress then
    .keyPress r.window r.u0.toUInt32 r.u1.toUInt32
  else if t == MappingNotify then
    .mappingNotify r.window (u64ToInt32 r.u0) (u64ToInt32 r.u1) (u64ToInt32 r.u2)
  else if t == MapRequest then
    .mapRequest r.window
  else if t == MotionNotify then
    .motionNotify r.window (u64ToInt32 r.u0) (u64ToInt32 r.u1)
      (u64ToInt32 r.u2) (u64ToInt32 r.u3) r.u4
  else if t == PropertyNotify then
    .propertyNotify r.window r.u0 (u64ToInt32 r.u1)
  else if t == ResizeRequest then
    .resizeRequest r.window (u64ToInt32 r.u0) (u64ToInt32 r.u1)
  else if t == UnmapNotify then
    .unmapNotify r.window (r.u0 != 0)
  else
    .other t r.window

end X11
