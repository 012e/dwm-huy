import Std.Data.HashMap
import X11
import Dwm.Drw

namespace Dwm

abbrev MonId := Nat

inductive LayoutKind where
  | tile
  | floating
  | monocle
  deriving BEq, Repr, Inhabited

def LayoutKind.symbol : LayoutKind → String
  | .tile => "tile"
  | .floating => "float"
  | .monocle => "monocle"

def LayoutKind.hasArrange : LayoutKind → Bool
  | .floating => false
  | _ => true

inductive ClickTarget where
  | tagBar
  | ltSymbol
  | statusText
  | winTitle
  | clientWin
  | rootWin
  deriving BEq, Repr

inductive Action where
  | spawn (cmd : Array String) (isDmenu : Bool := false)
  | toggleScratch (idx : Nat)
  | focusStack (delta : Int)
  | incNmaster (delta : Int)
  | setMfact (delta : Float)
  | zoom
  | view (tags : UInt32)
  | toggleView (tags : UInt32)
  | tag (tags : UInt32)
  | toggleTag (tags : UInt32)
  | killClient
  | setLayout (kind? : Option LayoutKind)
  | toggleBar
  | toggleFloating
  | toggleFullscr
  | fullscreen
  | toggleSticky
  | focusMon (dir : Int)
  | tagMon (dir : Int)
  | moveMouse
  | resizeMouse
  | quit
  deriving Repr

structure KeyBind where
  mod : UInt32
  keysym : X11.KeySym
  action : Action

structure ButtonBind where
  click : ClickTarget
  mask : UInt32
  button : UInt32
  action : Action

structure Rule where
  cls : Option String
  instanceName : Option String
  title : Option String
  tags : UInt32
  isFloating : Bool
  monitor : Int
  floatX : Int
  floatY : Int
  floatW : Int
  floatH : Int
  floatBorderPx : Int
  deriving Repr

structure Scratchpad where
  name : String
  cmd : Array String

structure Pertag where
  curTag : Nat
  prevTag : Nat
  nmasters : Array Int
  mfacts : Array Float
  sellts : Array Bool
  ltidxs : Array (LayoutKind × LayoutKind)
  showbars : Array Bool
  deriving Repr, Inhabited

def Pertag.getNmaster (p : Pertag) (i : Nat) (default : Int := 1) : Int :=
  p.nmasters.getD i default

def Pertag.getMfact (p : Pertag) (i : Nat) (default : Float := 0.55) : Float :=
  p.mfacts.getD i default

def Pertag.getSellt (p : Pertag) (i : Nat) : Bool :=
  p.sellts.getD i false

def Pertag.getLtPair (p : Pertag) (i : Nat) : LayoutKind × LayoutKind :=
  p.ltidxs.getD i (.tile, .floating)

def Pertag.setNmaster (p : Pertag) (i : Nat) (v : Int) : Pertag :=
  if i < p.nmasters.size then { p with nmasters := p.nmasters.set! i v } else p

def Pertag.setMfact (p : Pertag) (i : Nat) (v : Float) : Pertag :=
  if i < p.mfacts.size then { p with mfacts := p.mfacts.set! i v } else p

def Pertag.setSellt (p : Pertag) (i : Nat) (v : Bool) : Pertag :=
  if i < p.sellts.size then { p with sellts := p.sellts.set! i v } else p

def Pertag.setLtAt (p : Pertag) (i : Nat) (sellt : Bool) (lt : LayoutKind) : Pertag :=
  if i < p.ltidxs.size then
    let (l0, l1) := p.ltidxs.getD i (.tile, .floating)
    let pair := if sellt then (l0, lt) else (lt, l1)
    { p with ltidxs := p.ltidxs.set! i pair }
  else p

structure Client where
  win : X11.Window
  name : String := ""
  mina : Float := 0.0
  maxa : Float := 0.0
  x : Int := 0
  y : Int := 0
  w : Int := 0
  h : Int := 0
  oldx : Int := 0
  oldy : Int := 0
  oldw : Int := 0
  oldh : Int := 0
  basew : Int := 0
  baseh : Int := 0
  incw : Int := 0
  inch : Int := 0
  maxw : Int := 0
  maxh : Int := 0
  minw : Int := 0
  minh : Int := 0
  hintsvalid : Bool := false
  bw : Int := 0
  oldbw : Int := 0
  tags : UInt32 := 0
  isfixed : Bool := false
  isfloating : Bool := false
  isurgent : Bool := false
  neverfocus : Bool := false
  oldstate : Bool := false
  isfullscreen : Bool := false
  issticky : Bool := false
  floatborderpx : Int := 0
  hasfloatbw : Bool := false
  mon : MonId := 0
  deriving Inhabited

def Client.effectiveBorderWidth (c : Client) : Int :=
  if c.isfloating && c.hasfloatbw && !c.isfullscreen then c.floatborderpx
  else c.bw

structure Monitor where
  id : MonId
  num : Int
  ltsymbol : String
  mfact : Float
  nmaster : Int
  barY : Int
  mx : Int
  my : Int
  mw : Int
  mh : Int
  wx : Int
  wy : Int
  ww : Int
  wh : Int
  seltags : Bool
  sellt : Bool
  tagset0 : UInt32
  tagset1 : UInt32
  showbar : Bool
  topbar : Bool
  clients : List X11.Window
  sel : Option X11.Window
  stack : List X11.Window
  barwin : X11.Window
  lt0 : LayoutKind
  lt1 : LayoutKind
  pertag : Pertag
  deriving Inhabited

def Monitor.curTagset (m : Monitor) : UInt32 :=
  if m.seltags then m.tagset1 else m.tagset0

def Monitor.setCurTagset (m : Monitor) (ts : UInt32) : Monitor :=
  if m.seltags then { m with tagset1 := ts } else { m with tagset0 := ts }

def Monitor.curLayout (m : Monitor) : LayoutKind :=
  if m.sellt then m.lt1 else m.lt0

def Monitor.setCurLayout (m : Monitor) (lt : LayoutKind) : Monitor :=
  if m.sellt then { m with lt1 := lt } else { m with lt0 := lt }

def Monitor.setLayouts (m : Monitor) (sellt : Bool) (pair : LayoutKind × LayoutKind) : Monitor :=
  let cur := if sellt then pair.2 else pair.1
  { m with sellt, lt0 := pair.1, lt1 := pair.2, ltsymbol := cur.symbol }

structure WMAtoms where
  protocols : X11.Atom
  delete : X11.Atom
  state : X11.Atom
  takeFocus : X11.Atom

structure NetAtoms where
  supported : X11.Atom
  wmName : X11.Atom
  wmState : X11.Atom
  wmCheck : X11.Atom
  systemTray : X11.Atom
  systemTrayOP : X11.Atom
  systemTrayOrientation : X11.Atom
  systemTrayOrientationHorz : X11.Atom
  wmFullscreen : X11.Atom
  activeWindow : X11.Atom
  wmWindowType : X11.Atom
  wmWindowTypeDialog : X11.Atom
  clientList : X11.Atom

structure XAtoms where
  manager : X11.Atom
  xembed : X11.Atom
  xembedInfo : X11.Atom

structure Cursors where
  normal : X11.Cursor
  resize : X11.Cursor
  move : X11.Cursor

structure Schemes where
  norm : Drw.ColorScheme
  sel : Drw.ColorScheme

structure WMState where
  dpy : X11.Display
  screen : Int32
  root : X11.Window
  wmcheckwin : X11.Window
  sw : Int
  sh : Int
  bh : Int
  lrpad : Int
  running : Bool
  numlockmask : UInt32
  stext : String
  drw : Drw.Drw
  cursors : Cursors
  schemes : Schemes
  wmatoms : WMAtoms
  netatoms : NetAtoms
  xatoms : XAtoms
  mons : Array Monitor
  selmon : MonId
  clients : Std.HashMap X11.Window Client
  systrayWin : Option X11.Window
  systrayIcons : List Client
  lastMotionMon : Option MonId
  lastLayout : LayoutKind

abbrev DwmM := StateRefT WMState IO

end Dwm
