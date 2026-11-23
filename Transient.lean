import X11

def main : IO UInt32 := do
  let some dpy ← X11.openDisplay ""
    | return 1
  let screen ← X11.defaultScreen dpy
  let root ← X11.rootWindow dpy screen

  let f ← X11.createSimpleWindow dpy root 100 100 400 400 0 0 0
  X11.setWMNormalHintsFixed dpy f 400 400
  X11.storeName dpy f "floating"
  X11.mapWindow dpy f
  X11.selectInput dpy f X11.ExposureMask

  let mut t : X11.Window := X11.noneWin
  while true do
    match ← X11.nextEvent dpy with
    | none => break
    | some _ =>
      if t == X11.noneWin then
        IO.sleep 5000
        t ← X11.createSimpleWindow dpy root 50 50 100 100 0 0 0
        X11.setTransientForHint dpy t f
        X11.storeName dpy t "transient"
        X11.mapWindow dpy t
        X11.selectInput dpy t X11.ExposureMask

  X11.closeDisplay dpy
  return 0
