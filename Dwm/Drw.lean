import X11
import Dwm.Util

namespace Dwm.Drw

structure Fnt where
  xfont : X11.XftFont
  pattern : Option X11.FcPattern
  h : Int
  ascent : Int

structure ColorScheme where
  fg : X11.XftColor
  bg : X11.XftColor
  border : X11.XftColor
  fgPixel : X11.Pixel
  bgPixel : X11.Pixel
  borderPixel : X11.Pixel

structure Drw where
  dpy : X11.Display
  screen : Int32
  root : X11.Window
  w : IO.Ref Int
  h : IO.Ref Int
  drawable : IO.Ref X11.Drawable
  gc : X11.GC
  fonts : IO.Ref (Array Fnt)
  scheme : IO.Ref (Option ColorScheme)
  nomatches : IO.Ref (Array UInt32)
  ellipsisWidth : IO.Ref (Option Nat)
  invalidWidth : IO.Ref (Option Nat)

def create (dpy : X11.Display) (screen : Int32) (root : X11.Window)
    (w h : Int) : IO Drw := do
  let cw := Util.maxInt 1 w
  let ch := Util.maxInt 1 h
  let drawable ← X11.createPixmap dpy screen root cw.toNat.toUInt32 ch.toNat.toUInt32
  let gc ← X11.createGC dpy root
  return {
    dpy, screen, root
    w := ← IO.mkRef cw
    h := ← IO.mkRef ch
    drawable := ← IO.mkRef drawable
    gc
    fonts := ← IO.mkRef #[]
    scheme := ← IO.mkRef none
    nomatches := ← IO.mkRef (Array.replicate 128 0)
    ellipsisWidth := ← IO.mkRef none
    invalidWidth := ← IO.mkRef none
  }

def resize (drw : Drw) (w h : Int) : IO Unit := do
  let cw := Util.maxInt 1 w
  let ch := Util.maxInt 1 h
  drw.w.set cw
  drw.h.set ch
  let oldPm ← drw.drawable.get
  if oldPm != 0 then
    X11.freePixmap drw.dpy oldPm
  let pm ← X11.createPixmap drw.dpy drw.screen drw.root
    cw.toNat.toUInt32 ch.toNat.toUInt32
  drw.drawable.set pm

def fontsetFree (dpy : X11.Display) (fonts : Array Fnt) : IO Unit := do
  for f in fonts do
    if let some pat := f.pattern then
      X11.fcPatternDestroy pat
    X11.xftFontClose dpy f.xfont

def free (drw : Drw) : IO Unit := do
  let pm ← drw.drawable.get
  if pm != 0 then
    X11.freePixmap drw.dpy pm
    drw.drawable.set 0
  X11.freeGC drw.dpy drw.gc
  let fonts ← drw.fonts.get
  fontsetFree drw.dpy fonts
  drw.fonts.set #[]

private def xfontCreate (drw : Drw) (fontname : String) : IO (Option Fnt) := do
  let some xf ← X11.xftFontOpenName drw.dpy drw.screen fontname
    | IO.eprintln s!"error, cannot load font from name: '{fontname}'"
      return none
  let some pat ← X11.fcNameParse fontname
    | IO.eprintln s!"error, cannot parse font name to pattern: '{fontname}'"
      X11.xftFontClose drw.dpy xf
      return none
  let (asc, desc) ← X11.xftFontMetrics xf
  return some {
    xfont := xf
    pattern := some pat
    h := Util.maxInt 1 (asc.toInt + desc.toInt)
    ascent := asc.toInt
  }

def fontsetCreate (drw : Drw) (fontNames : Array String) : IO (Array Fnt) := do
  let oldFonts ← drw.fonts.get
  if !oldFonts.isEmpty then
    fontsetFree drw.dpy oldFonts
  let mut res : Array Fnt := #[]
  for name in fontNames do
    if let some f ← xfontCreate drw name then
      res := res.push f
  drw.fonts.set res
  drw.nomatches.set (Array.replicate 128 0)
  drw.ellipsisWidth.set none
  drw.invalidWidth.set none
  return res

def clrCreate (drw : Drw) (clrname : String) : IO (X11.XftColor × X11.Pixel) := do
  let some clr ← X11.xftColorAllocName drw.dpy drw.screen clrname
    | Util.die s!"error, cannot allocate color '{clrname}'"
  let px ← X11.xftColorPixel clr
  return (clr, px)

def scmCreate (drw : Drw) (fg bg border : String) : IO ColorScheme := do
  let (cFg, pFg) ← clrCreate drw fg
  let (cBg, pBg) ← clrCreate drw bg
  let (cBd, pBd) ← clrCreate drw border
  return {
    fg := cFg, bg := cBg, border := cBd
    fgPixel := pFg, bgPixel := pBg, borderPixel := pBd
  }

def scmFree (drw : Drw) (scm : ColorScheme) : IO Unit := do
  X11.xftColorFree drw.dpy drw.screen scm.fg
  X11.xftColorFree drw.dpy drw.screen scm.bg
  X11.xftColorFree drw.dpy drw.screen scm.border

def setScheme (drw : Drw) (scm : ColorScheme) : IO Unit :=
  drw.scheme.set (some scm)

def curCreate (drw : Drw) (shape : UInt32) : IO X11.Cursor :=
  X11.createFontCursor drw.dpy shape

def curFree (drw : Drw) (cursor : X11.Cursor) : IO Unit :=
  X11.freeCursor drw.dpy cursor

def rect (drw : Drw) (x y w h : Int) (filled invert : Bool) : IO Unit := do
  let some scm ← drw.scheme.get | return
  let d ← drw.drawable.get
  X11.setForeground drw.dpy drw.gc (if invert then scm.bgPixel else scm.fgPixel)
  if filled then
    X11.fillRectangle drw.dpy d drw.gc
      (Int32.ofInt x) (Int32.ofInt y) w.toNat.toUInt32 h.toNat.toUInt32
  else
    X11.drawRectangle drw.dpy d drw.gc
      (Int32.ofInt x) (Int32.ofInt y) (w - 1).toNat.toUInt32 (h - 1).toNat.toUInt32

def polygon (drw : Drw) (x y ow oh sw sh : Int) (points : Array (Int × Int))
    (shape : UInt32) (filled : Bool) : IO Unit := do
  let some scm ← drw.scheme.get | return
  let d ← drw.drawable.get
  X11.setForeground drw.dpy drw.gc scm.fgPixel
  let sw' := if filled then sw else sw - 1
  let sh' := if filled then sh else sh - 1
  let ow' := if ow == 0 then 1 else ow
  let oh' := if oh == 0 then 1 else oh
  let mut coords : Array Int32 := Array.mkEmpty (points.size * 2)
  for (px, py) in points do
    coords := coords.push (Int32.ofInt (px * sw' / ow' + x))
    coords := coords.push (Int32.ofInt (py * sh' / oh' + y))
  X11.drawPolygonRaw drw.dpy d drw.gc coords shape filled

def fontGetExts (drw : Drw) (font : Fnt) (bytes : ByteArray)
    (offset len : Nat) : IO (Nat × Int) := do
  let w ← X11.xftTextExtentsWidth drw.dpy font.xfont bytes
    offset.toUInt32 len.toUInt32
  return (w.toNat, font.h)

private def nomatchHash (cp : UInt32) : Nat × Nat :=
  let h0 := ((cp >>> 16) ^^^ cp) * 0x21F0AAAD
  let h1 := ((h0 >>> 15) ^^^ h0) * 0xD35A2D97
  let idx0 := (((h1 >>> 15) ^^^ h1) % 128).toNat
  let idx1 := ((h1 >>> 17) % 128).toNat
  (idx0, idx1)

partial def text (drw : Drw) (x y : Int) (w h lpad : Nat) (str : String)
    (invert : Bool) (clampW : Option Nat := none) : IO Int := do
  let render := x != 0 || y != 0 || w != 0 || h != 0
  let fonts ← drw.fonts.get
  if fonts.isEmpty then return 0
  let scmOpt ← drw.scheme.get
  if render && (scmOpt.isNone || w == 0) then return 0

  let mut curX := x
  let mut remW := if render then w else clampW.getD 0xFFFFFFFF
  let mut dOpt : Option X11.XftDraw := none
  let drawable ← drw.drawable.get

  if render then
    let some scm := scmOpt | return 0
    X11.setForeground drw.dpy drw.gc (if invert then scm.fgPixel else scm.bgPixel)
    X11.fillRectangle drw.dpy drawable drw.gc
      (Int32.ofInt x) (Int32.ofInt y) w.toUInt32 h.toUInt32
    if w < lpad then
      return x + Int.ofNat w
    let xd ← X11.xftDrawCreate drw.dpy drw.screen drawable
    dOpt := some xd
    curX := curX + Int.ofNat lpad
    remW := remW - lpad

  if render then
    if (← drw.ellipsisWidth.get).isNone then
      let w0 ← text drw 0 0 0 0 0 "..." false
      drw.ellipsisWidth.set (some w0.toNat)
    if (← drw.invalidWidth.get).isNone then
      let w0 ← text drw 0 0 0 0 0 "\uFFFD" false
      drw.invalidWidth.set (some w0.toNat)

  let ellipsisW := (← drw.ellipsisWidth.get).getD 0
  let mut invalidWOpt ← drw.invalidWidth.get
  let bytes := str.toUTF8
  let mut pos : Nat := 0
  let mut usedFontIdx : Nat := 0
  let mut overflow := false
  let mut ellipsisX : Int := 0
  let mut ellipsisRemW : Nat := 0
  let mut charexists := false

  while pos < bytes.size && !overflow do
    let curFonts ← drw.fonts.get
    let startPos := pos
    let mut ew : Nat := 0
    let mut utf8StrLen : Nat := 0
    let mut ellipsisLen : Nat := 0
    let mut utf8Err := false
    let mut errWidth : Nat := 0
    let mut nextFontIdx : Option Nat := none

    while pos < bytes.size do
      let (cp, charLen, isErr) := Util.utf8Decode bytes pos
      if isErr then
        let iw ← match invalidWOpt with
          | some wNat => pure wNat
          | none =>
            let w0 ← text drw 0 0 0 0 0 "\uFFFD" false
            let wNat := w0.toNat
            drw.invalidWidth.set (some wNat)
            invalidWOpt := some wNat
            pure wNat
        if ew + ellipsisW <= remW then
          ellipsisX := curX + Int.ofNat ew
          ellipsisRemW := remW - ew
          ellipsisLen := utf8StrLen
        if ew + iw > remW then
          overflow := true
          if !render then
            curX := curX + Int.ofNat iw
          else
            utf8StrLen := ellipsisLen
        else
          utf8Err := true
          errWidth := iw
          pos := pos + charLen
        break
      let mut foundIdx : Option Nat := none
      let mut tmpW : Nat := 0
      for idx in [0:curFonts.size] do
        if let some cf := curFonts[idx]? then
          let ex ← if charexists then pure true else X11.xftCharExists drw.dpy cf.xfont cp
          if ex then
            charexists := true
            let (cw, _) ← fontGetExts drw cf bytes pos charLen
            tmpW := cw
            foundIdx := some idx
            break

      if charexists then
        if ew + ellipsisW <= remW then
          ellipsisX := curX + Int.ofNat ew
          ellipsisRemW := remW - ew
          ellipsisLen := utf8StrLen
        if ew + tmpW > remW then
          overflow := true
          if !render then
            curX := curX + Int.ofNat tmpW
          else
            utf8StrLen := ellipsisLen
        else if foundIdx == some usedFontIdx then
          pos := pos + charLen
          utf8StrLen := utf8StrLen + charLen
          ew := ew + tmpW
        else
          nextFontIdx := foundIdx

      if overflow || !charexists || nextFontIdx.isSome then
        break
      else
        charexists := false

    if utf8StrLen > 0 then
      if render then
        if let (some xd, some scm, some uf) := (dOpt, scmOpt, curFonts[usedFontIdx]?) then
          let ty := y + (Int.ofNat h - uf.h) / 2 + uf.ascent
          let clr := if invert then scm.bg else scm.fg
          X11.xftDrawStringUtf8 xd clr uf.xfont
            (Int32.ofInt curX) (Int32.ofInt ty) bytes startPos.toUInt32 utf8StrLen.toUInt32
      curX := curX + Int.ofNat ew
      remW := remW - ew

    if utf8Err && !overflow then
      if render && remW > 0 then
        let _ ← text drw curX y remW h 0 "\uFFFD" invert
      curX := curX + Int.ofNat errWidth
      remW := remW - errWidth

    if render && overflow && ellipsisRemW > 0 then
      let _ ← text drw ellipsisX y ellipsisRemW h 0 "..." invert

    if pos >= bytes.size || overflow then
      break
    else if utf8Err then
      charexists := false
    else if let some ni := nextFontIdx then
      charexists := false
      usedFontIdx := ni
    else
      let (cp, _, _) := Util.utf8Decode bytes pos
      let (h0, h1) := nomatchHash cp
      let nm ← drw.nomatches.get
      if nm.getD h0 0 == cp || nm.getD h1 0 == cp then
        charexists := true
        usedFontIdx := 0
      else
        let mut matched := false
        if let some basePat := curFonts[0]?.bind (·.pattern) then
          if let some fbXf ← X11.xftMatchFallbackFont drw.dpy drw.screen basePat cp then
            let ex ← X11.xftCharExists drw.dpy fbXf cp
            if ex then
              let (asc, desc) ← X11.xftFontMetrics fbXf
              let fbFont : Fnt := {
                xfont := fbXf
                pattern := none
                h := Util.maxInt 1 (asc.toInt + desc.toInt)
                ascent := asc.toInt
              }
              let newIdx := curFonts.size
              drw.fonts.set (curFonts.push fbFont)
              usedFontIdx := newIdx
              matched := true
            else
              X11.xftFontClose drw.dpy fbXf
        if matched then
          charexists := false
        else
          let slot := if nm.getD h0 0 != 0 then h1 else h0
          if hSlot : slot < nm.size then
            drw.nomatches.set (nm.set slot cp)
          charexists := true
          usedFontIdx := 0

  if let some xd := dOpt then
    X11.xftDrawDestroy xd
  return curX + (if render then Int.ofNat remW else 0)

def fontsetGetWidth (drw : Drw) (str : String) : IO Nat := do
  let fonts ← drw.fonts.get
  if fonts.isEmpty || str.isEmpty then return 0
  let w ← text drw 0 0 0 0 0 str false
  return w.toNat

def fontsetGetWidthClamp (drw : Drw) (str : String) (n : Nat) : IO Nat := do
  let fonts ← drw.fonts.get
  if fonts.isEmpty || str.isEmpty || n == 0 then return 0
  let w ← text drw 0 0 0 0 0 str false (some n)
  return min n w.toNat

def map (drw : Drw) (win : X11.Window) (x y : Int) (w h : Int) : IO Unit := do
  let d ← drw.drawable.get
  X11.copyArea drw.dpy d win drw.gc
    (Int32.ofInt x) (Int32.ofInt y) w.toNat.toUInt32 h.toNat.toUInt32
    (Int32.ofInt x) (Int32.ofInt y)
  X11.sync drw.dpy false

end Dwm.Drw
