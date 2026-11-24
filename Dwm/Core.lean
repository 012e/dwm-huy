import X11
import Dwm.Util
import Dwm.Drw
import Dwm.Types
import Dwm.Config
import Dwm.Pure

namespace Dwm

private def textW (s : String) : DwmM Int := do
  let st ← get
  let w ← Drw.fontsetGetWidth st.drw s
  return Int.ofNat w + st.lrpad

private def getMon? (id : MonId) : DwmM (Option Monitor) := do
  return (← get).mons[id]?

private def getSelMon? : DwmM (Option Monitor) := do
  let st ← get
  return st.mons[st.selmon]?

private def modifyMon (id : MonId) (f : Monitor → Monitor) : DwmM Unit :=
  modify fun st =>
    if h : id < st.mons.size then
      { st with mons := st.mons.set id (f st.mons[id]) }
    else st

private def getClient? (w : X11.Window) : DwmM (Option Client) := do
  return (← get).clients[w]?

private def setClient (c : Client) : DwmM Unit :=
  modify fun st => { st with clients := st.clients.insert c.win c }

private def modifyClient (w : X11.Window) (f : Client → Client) : DwmM Unit :=
  modify fun st =>
    match st.clients[w]? with
    | some c => { st with clients := st.clients.insert w (f c) }
    | none => st

private def isClientVisible (c : Client) (m : Monitor) : Bool :=
  Pure.isVisible c.tags m.curTagset c.issticky

private def attach (w : X11.Window) (monId : MonId) : DwmM Unit :=
  modifyMon monId fun m => { m with clients := w :: m.clients }

private def attachStack (w : X11.Window) (monId : MonId) : DwmM Unit :=
  modifyMon monId fun m => { m with stack := w :: m.stack }

private def detach (w : X11.Window) (monId : MonId) : DwmM Unit :=
  modifyMon monId fun m => { m with clients := m.clients.filter (· != w) }

private def detachStack (w : X11.Window) (monId : MonId) : DwmM Unit := do
  let st ← get
  let some m := st.mons[monId]? | return
  let newStack := m.stack.filter (· != w)
  let newSel :=
    if m.sel == some w then
      newStack.find? fun sw =>
        match st.clients[sw]? with
        | some c => isClientVisible c m
        | none => false
    else m.sel
  modifyMon monId fun m => { m with stack := newStack, sel := newSel }

private def nextTiled (mon : Monitor) (wins : List X11.Window)
    (clients : Std.HashMap X11.Window Client) : List X11.Window :=
  wins.filter fun w =>
    match clients[w]? with
    | some c => !c.isfloating && isClientVisible c mon
    | none => false

def winToClient (w : X11.Window) : DwmM (Option Client) :=
  getClient? w

def winToSystrayIcon (w : X11.Window) : DwmM (Option Client) := do
  if !Config.showsystray || w == X11.noneWin then return none
  return (← get).systrayIcons.find? (·.win == w)

def winToMon (w : X11.Window) : DwmM MonId := do
  let st ← get
  if w == st.root then
    if let some (rx, ry) ← X11.queryPointer st.dpy st.root then
      let rects := st.mons.map fun m => (m.mx, m.my, m.mw, m.mh)
      return Pure.rectToMonIdx rects st.selmon rx.toInt ry.toInt 1 1
  for m in st.mons do
    if w == m.barwin then
      return m.id
  if let some c := st.clients[w]? then
    return c.mon
  return st.selmon

def rectToMon (x y w h : Int) : DwmM MonId := do
  let st ← get
  let rects := st.mons.map fun m => (m.mx, m.my, m.mw, m.mh)
  return Pure.rectToMonIdx rects st.selmon x y w h

def dirToMon (dir : Int) : DwmM MonId := do
  let st ← get
  return Pure.dirToMonIdx st.mons.size st.selmon dir

def systrayToMon (m? : Option MonId) : DwmM (Option MonId) := do
  let st ← get
  if st.mons.isEmpty then return none
  if Config.systraypinning == 0 then
    match m? with
    | none => return some st.selmon
    | some mid => return if mid == st.selmon then some mid else none
  let idx := Pure.systrayToMonIdx st.mons.size st.selmon
    Config.systraypinning Config.systraypinningfailfirst
  return some idx

def getSystrayWidth : DwmM Int := do
  let st ← get
  let mapped := st.systrayIcons.filter (·.tags != 0)
  return Pure.computeSystrayWidth (mapped.map (·.w))
    Config.systrayspacing Config.showsystray

def createMon (id : MonId) (num : Int) : Monitor := Id.run do
  let numRegular := Config.tags.size
  let nmasters := Array.replicate (numRegular + 1) Config.nmaster
  let mfacts := Array.replicate (numRegular + 1) Config.mfact
  let sellts := Array.replicate (numRegular + 1) false
  let showbars := Array.replicate (numRegular + 1) Config.showbar
  let mut ltidxs : Array (LayoutKind × LayoutKind) := #[]
  for i in [0:numRegular + 1] do
    let lt0 := if i >= 1 then Config.taglayouts.getD (i - 1) .tile else .tile
    ltidxs := ltidxs.push (lt0, .floating)
  let pertag : Pertag := {
    curTag := 1, prevTag := 1
    nmasters, mfacts, sellts, ltidxs, showbars
  }
  let (initLt0, initLt1) := pertag.getLtPair 1
  {
    id, num
    ltsymbol := initLt0.symbol
    mfact := Config.mfact
    nmaster := Config.nmaster
    barY := 0, mx := 0, my := 0, mw := 0, mh := 0
    wx := 0, wy := 0, ww := 0, wh := 0
    seltags := false, sellt := false
    tagset0 := 1, tagset1 := 1
    showbar := Config.showbar
    topbar := Config.topbar
    clients := [], sel := none, stack := []
    barwin := X11.noneWin
    lt0 := initLt0, lt1 := initLt1
    pertag
  }

def updateBarPos (monId : MonId) : DwmM Unit := do
  let bh := (← get).bh
  modifyMon monId fun m =>
    let wy0 := m.my
    let wh0 := m.mh
    if m.showbar then
      let wh1 := Util.maxInt 1 (wh0 - bh)
      let by1 := if m.topbar then wy0 else wy0 + wh1
      let wy1 := if m.topbar then wy0 + bh else wy0
      { m with wy := wy1, wh := wh1, barY := by1 }
    else
      { m with wy := wy0, wh := wh0, barY := -bh }

def resizeBarWin (monId : MonId) : DwmM Unit := do
  let st ← get
  let some m := st.mons[monId]? | return
  if m.barwin == X11.noneWin then return
  let mut w := m.ww
  let stMon? ← systrayToMon (some monId)
  if Config.showsystray && stMon? == some monId && Config.systrayonleft == 0 then
    let stw ← getSystrayWidth
    w := w - stw
  let rw := Util.maxInt 1 w
  X11.moveResizeWindow st.dpy m.barwin
    (Int32.ofInt m.wx) (Int32.ofInt m.barY) rw.toNat.toUInt32 st.bh.toNat.toUInt32

def effectiveBorderWidth (c : Client) : Int :=
  c.effectiveBorderWidth

def actualBorderWidth (c : Client) : DwmM Int := do
  let st ← get
  let bwInit := effectiveBorderWidth c
  match st.mons[c.mon]? with
  | none => return bwInit
  | some m =>
    if !m.clients.contains c.win then return bwInit
    let tiled := nextTiled m m.clients st.clients
    let isSingleTiled := tiled == [c.win]
    let (_, _, rbw) := Pure.computeNoBorder isSingleTiled m.curLayout c.isfullscreen c.isfloating c.w c.h bwInit
    return rbw

def configureWithBw (c : Client) (bw : Int) : DwmM Unit := do
  let st ← get
  X11.sendConfigureEvent st.dpy c.win
    (Int32.ofInt c.x) (Int32.ofInt c.y)
    (Int32.ofInt c.w) (Int32.ofInt c.h) (Int32.ofInt bw)

def configure (c : Client) : DwmM Unit := do
  let bw ← actualBorderWidth c
  configureWithBw c bw

def readSizeHints (dpy : X11.Display) (win : X11.Window) (c : Client) : IO Client := do
  let sh ← X11.getWMNormalHints dpy win
  let basew := Util.maxInt 0 <|
    if (sh.flags &&& X11.PBaseSize) != 0 then sh.basew
    else if (sh.flags &&& X11.PMinSize) != 0 then sh.minw
    else 0
  let baseh := Util.maxInt 0 <|
    if (sh.flags &&& X11.PBaseSize) != 0 then sh.baseh
    else if (sh.flags &&& X11.PMinSize) != 0 then sh.minh
    else 0
  let incw := if (sh.flags &&& X11.PResizeInc) != 0 then sh.incw else 0
  let inch := if (sh.flags &&& X11.PResizeInc) != 0 then sh.inch else 0
  let maxw := if (sh.flags &&& X11.PMaxSize) != 0 then sh.maxw else 0
  let maxh := if (sh.flags &&& X11.PMaxSize) != 0 then sh.maxh else 0
  let minw := Util.maxInt 0 <|
    if (sh.flags &&& X11.PMinSize) != 0 then sh.minw
    else if (sh.flags &&& X11.PBaseSize) != 0 then sh.basew
    else 0
  let minh := Util.maxInt 0 <|
    if (sh.flags &&& X11.PMinSize) != 0 then sh.minh
    else if (sh.flags &&& X11.PBaseSize) != 0 then sh.baseh
    else 0
  let (mina, maxa) :=
    if (sh.flags &&& X11.PAspect) != 0 then
      let ma := if sh.minAspectX > 0 && sh.minAspectY > 0 then Float.ofInt sh.minAspectY / Float.ofInt sh.minAspectX else 0.0
      let xa := if sh.maxAspectX > 0 && sh.maxAspectY > 0 then Float.ofInt sh.maxAspectX / Float.ofInt sh.maxAspectY else 0.0
      (ma, xa)
    else (0.0, 0.0)
  let isfixed := maxw > 0 && maxh > 0 && maxw == minw && maxh == minh
  return {
    c with
    basew, baseh, incw, inch, maxw, maxh, minw, minh, mina, maxa, isfixed
    hintsvalid := true
  }

def updateSizeHints (win : X11.Window) : DwmM Unit := do
  let st ← get
  let some c := st.clients[win]? | return
  let c' ← readSizeHints st.dpy win c
  setClient c'

def applySizeHints (win : X11.Window) (x y w h : Int) (interact : Bool) :
    DwmM (Bool × Int × Int × Int × Int) := do
  let st ← get
  let some c := st.clients[win]? | return (false, x, y, w, h)
  let some m0 := st.mons[c.mon]? | return (false, x, y, w, h)
  if !c.hintsvalid && (Config.resizehints || c.isfloating || !m0.curLayout.hasArrange) then
    updateSizeHints win
  let st ← get
  let some c := st.clients[win]? | return (false, x, y, w, h)
  let some m := st.mons[c.mon]? | return (false, x, y, w, h)
  return Pure.applySizeHintsPure c m st.sw st.sh st.bh Config.resizehints m.curLayout.hasArrange x y w h interact

def resizeClient (win : X11.Window) (x y w h : Int) (preserveOld : Bool := false) : DwmM Unit := do
  let st ← get
  let some c0 := st.clients[win]? | return
  let some m := st.mons[c0.mon]? | return
  let bwInit := effectiveBorderWidth c0
  let tiled := nextTiled m m.clients st.clients
  let isSingleTiled := tiled == [win]
  let layoutKind := m.curLayout
  let (rw, rh, rbw) := Pure.computeNoBorder isSingleTiled layoutKind c0.isfullscreen c0.isfloating w h bwInit
  modifyClient win fun c => {
    c with
    oldx := if preserveOld then c.oldx else c.x, x := x
    oldy := if preserveOld then c.oldy else c.y, y := y
    oldw := if preserveOld then c.oldw else c.w, w := rw
    oldh := if preserveOld then c.oldh else c.h, h := rh
  }
  let mask := X11.CWX ||| X11.CWY ||| X11.CWWidth ||| X11.CWHeight ||| X11.CWBorderWidth
  X11.configureWindow st.dpy win mask
    (Int32.ofInt x) (Int32.ofInt y) (Int32.ofInt rw) (Int32.ofInt rh) (Int32.ofInt rbw)
    X11.noneWin 0
  if let some c1 ← getClient? win then
    configureWithBw c1 rbw
  X11.sync st.dpy false

def resize (win : X11.Window) (x y w h : Int) (interact : Bool) : DwmM Unit := do
  let (changed, nx, ny, nw, nh) ← applySizeHints win x y w h interact
  let needResize ←
    if changed then pure true
    else do
      let st ← get
      match st.clients[win]?, st.clients[win]?.bind (fun c => st.mons[c.mon]?) with
      | some c, some m =>
        let bwInit := effectiveBorderWidth c
        let isSingleTiled := nextTiled m m.clients st.clients == [win]
        let (rw, rh, _) := Pure.computeNoBorder isSingleTiled m.curLayout c.isfullscreen c.isfloating nw nh bwInit
        pure (rw != c.w || rh != c.h)
      | _, _ => pure false
  if needResize then
    resizeClient win nx ny nw nh

def drawBar (monId : MonId) : DwmM Unit := do
  let st ← get
  let some m := st.mons[monId]? | return
  if !m.showbar then return
  let mut stw : Int := 0
  let stMon? ← systrayToMon (some monId)
  if Config.showsystray && stMon? == some monId && Config.systrayonleft == 0 then
    stw ← getSystrayWidth

  let mut tw : Int := 0
  if monId == st.selmon then
    Drw.setScheme st.drw st.schemes.norm
    let stW ← textW st.stext
    tw := stW - st.lrpad / 2 + 2
    let _ ← Drw.text st.drw (m.ww - tw - stw) 0 tw.toNat st.bh.toNat
      (st.lrpad / 2 - 2).toNat st.stext false

  resizeBarWin monId

  let mut occ : UInt32 := 0
  let mut urg : UInt32 := 0
  for cw in m.clients do
    if let some c := st.clients[cw]? then
      if c.tags != 255 then
        occ := occ ||| c.tags
      if c.isurgent then
        urg := urg ||| c.tags

  let selWin := (← getSelMon?).bind (·.sel)
  let mut x : Int := 0
  for h : i in [0:Config.tags.size] do
    let bit := (1 : UInt32) <<< i.toUInt32
    if (occ &&& bit) == 0 && (m.curTagset &&& bit) == 0 then
      continue
    let tagName := Config.tags[i]
    let w ← textW tagName
    let isSelTag := (m.curTagset &&& bit) != 0
    Drw.setScheme st.drw (if isSelTag then st.schemes.sel else st.schemes.norm)
    let isUrg := (urg &&& bit) != 0
    let _ ← Drw.text st.drw x 0 w.toNat st.bh.toNat (st.lrpad / 2).toNat tagName isUrg
    let mut indn : Int := 0
    for cw in m.clients do
      if let some c := st.clients[cw]? then
        if (c.tags &&& bit) != 0 then
          let indW : Int := if selWin == some c.win then 6 else 1
          Drw.rect st.drw x (1 + indn * 2) indW 1 true isUrg
          indn := indn + 1
    x := x + w

  let mut ltsym := m.ltsymbol
  if m.curLayout == .monocle then
    let tiled := nextTiled m m.clients st.clients
    let topTiled := m.stack.find? (tiled.contains ·)
    ltsym := Pure.computeMonocleLabel tiled topTiled
    modifyMon monId fun mon => { mon with ltsymbol := ltsym }

  let ltW ← textW ltsym
  Drw.setScheme st.drw st.schemes.norm
  x ← Drw.text st.drw x 0 ltW.toNat st.bh.toNat (st.lrpad / 2).toNat ltsym false

  let remW := m.ww - tw - stw - x
  if remW > st.bh then
    let fontH := match (← st.drw.fonts.get)[0]? with | some f => f.h | none => 1
    let boxs := fontH / 9
    let boxw := fontH / 6 + 2
    match m.sel.bind (st.clients[·]?) with
    | some selC =>
      Drw.setScheme st.drw (if monId == st.selmon then st.schemes.sel else st.schemes.norm)
      let _ ← Drw.text st.drw x 0 remW.toNat st.bh.toNat (st.lrpad / 2).toNat selC.name false
      if selC.isfloating then
        Drw.rect st.drw (x + boxs) boxs boxw boxw selC.isfixed false
      if selC.issticky then
        let sy := if selC.isfloating then boxs * 2 + boxw else boxs
        let (bbx, bby) := Config.stickyiconbb
        let sh := if bbx != 0 then boxw * bby / bbx else boxw
        let filled := (selC.tags &&& m.curTagset) != 0
        Drw.polygon st.drw (x + boxs) sy bbx bby boxw sh Config.stickyicon X11.Nonconvex filled
    | none =>
      Drw.setScheme st.drw st.schemes.norm
      Drw.rect st.drw x 0 remW st.bh true true

  if m.ww > stw then
    Drw.map st.drw m.barwin 0 0 (m.ww - stw) st.bh

def drawBars : DwmM Unit := do
  let n := (← get).mons.size
  for i in [0:n] do
    drawBar i

def restack (monId : MonId) : DwmM Unit := do
  drawBar monId
  let st ← get
  let some m := st.mons[monId]? | return
  let some selWin := m.sel | return
  let some selC := st.clients[selWin]? | return
  if selC.isfloating || !m.curLayout.hasArrange then
    X11.raiseWindow st.dpy selWin
  if m.curLayout.hasArrange && m.barwin != X11.noneWin then
    let mut sibling := m.barwin
    for sw in m.stack do
      if let some c := st.clients[sw]? then
        if !c.isfloating && isClientVisible c m then
          X11.configureWindow st.dpy sw (X11.CWSibling ||| X11.CWStackMode)
            0 0 0 0 0 sibling X11.Below
          sibling := sw
  X11.sync st.dpy false
  X11.drainEnterNotify st.dpy

partial def showHideList (wins : List X11.Window) (mon : Monitor) : DwmM Unit := do
  match wins with
  | [] => return
  | w :: rest =>
    let st ← get
    match st.clients[w]? with
    | none => showHideList rest mon
    | some c =>
      if isClientVisible c mon then
        let mut cx := c.x
        let mut cy := c.y
        let bw := c.effectiveBorderWidth
        if (c.tags &&& Config.spTagMask) != 0 && c.isfloating then
          cx := mon.wx + (mon.ww / 2 - Pure.clientWidth c.w bw / 2)
          cy := mon.wy + (mon.wh / 2 - Pure.clientHeight c.h bw / 2)
          modifyClient w fun cl => { cl with x := cx, y := cy }
        X11.moveWindow st.dpy w (Int32.ofInt cx) (Int32.ofInt cy)
        if (!mon.curLayout.hasArrange || c.isfloating) && !c.isfullscreen then
          resize w cx cy c.w c.h false
        showHideList rest mon
      else
        showHideList rest mon
        let bw := c.effectiveBorderWidth
        X11.moveWindow st.dpy w (Int32.ofInt (Pure.clientWidth c.w bw * (-2))) (Int32.ofInt c.y)

def tileMon (monId : MonId) : DwmM Unit := do
  let st ← get
  let some m := st.mons[monId]? | return
  let tiled := nextTiled m m.clients st.clients
  let n := Int.ofNat tiled.length
  if n == 0 then return
  let mw : Int :=
    if n > m.nmaster then
      if m.nmaster > 0 then Util.floatToNonnegInt (Float.ofInt m.ww * m.mfact) else 0
    else m.ww
  let mut my : Int := 0
  let mut ty : Int := 0
  let mut idx : Int := 0
  for w in tiled do
    let some c := (← get).clients[w]? | continue
    if idx < m.nmaster then
      let denom := Util.minInt n m.nmaster - idx
      let h := (m.wh - my) / (if denom > 0 then denom else 1)
      resize w m.wx (m.wy + my) (mw - 2 * c.bw) (h - 2 * c.bw) false
      if let some c' := (← get).clients[w]? then
        if my + Pure.clientHeight c'.h c'.bw < m.wh then
          my := my + Pure.clientHeight c'.h c'.bw
    else
      let denom := n - idx
      let h := (m.wh - ty) / (if denom > 0 then denom else 1)
      resize w (m.wx + mw) (m.wy + ty) (m.ww - mw - 2 * c.bw) (h - 2 * c.bw) false
      if let some c' := (← get).clients[w]? then
        if ty + Pure.clientHeight c'.h c'.bw < m.wh then
          ty := ty + Pure.clientHeight c'.h c'.bw
    idx := idx + 1

def monocleMon (monId : MonId) : DwmM Unit := do
  let st ← get
  let some m := st.mons[monId]? | return
  let mut rest : List X11.Window := m.stack
  let mut firstTiled : Option X11.Window := none
  while let w :: tail := rest do
    rest := tail
    if let some c := st.clients[w]? then
      if isClientVisible c m && !c.isfloating then
        firstTiled := some w
        break
  if let some w := firstTiled then
    if let some c := (← get).clients[w]? then
      X11.moveWindow st.dpy w (Int32.ofInt m.wx) (Int32.ofInt m.wy)
      resize w m.wx m.wy (m.ww - 2 * c.bw) (m.wh - 2 * c.bw) false
  for w in rest do
    if let some c := (← get).clients[w]? then
      if !c.isfloating && isClientVisible c m then
        X11.moveWindow st.dpy w (Int32.ofInt (Pure.clientWidth c.w c.bw * (-2))) (Int32.ofInt c.y)

def arrangeMon (monId : MonId) : DwmM Unit := do
  let some m ← getMon? monId | return
  let lt := m.curLayout
  modifyMon monId fun mon => { mon with ltsymbol := lt.symbol }
  match lt with
  | .tile => tileMon monId
  | .monocle => monocleMon monId
  | .floating => pure ()

def arrange (monId? : Option MonId) : DwmM Unit := do
  let st ← get
  match monId? with
  | some mid =>
    let some m := st.mons[mid]? | return
    showHideList m.stack m
    arrangeMon mid
    restack mid
  | none =>
    for mid in [0:st.mons.size] do
      if let some m ← getMon? mid then
        showHideList m.stack m
    for mid in [0:st.mons.size] do
      arrangeMon mid

def sendEvent (win : X11.Window) (proto : X11.Atom) (mask : UInt64)
    (d0 d1 d2 d3 d4 : UInt64) : DwmM Bool := do
  let st ← get
  let (existsProto, mt) ←
    if proto == st.wmatoms.takeFocus || proto == st.wmatoms.delete then
      let protos ← X11.getWMProtocols st.dpy win
      pure (protos.contains proto, st.wmatoms.protocols)
    else
      pure (true, proto)
  if existsProto then
    X11.sendClientMessage st.dpy win mt mask d0 d1 d2 d3 d4
  return existsProto

def setClientState (win : X11.Window) (state : Int) : DwmM Unit := do
  let st ← get
  X11.changePropWMState st.dpy win st.wmatoms.state state.toNat.toUInt64

def setFocus (win : X11.Window) : DwmM Unit := do
  let st ← get
  let some c := st.clients[win]? | return
  if !c.neverfocus then
    X11.setInputFocus st.dpy win
  X11.changePropWindow st.dpy st.root st.netatoms.activeWindow false win
  let _ ← sendEvent win st.wmatoms.takeFocus X11.NoEventMask st.wmatoms.takeFocus 0 0 0 0

def setUrgent (win : X11.Window) (urg : Bool) : DwmM Unit := do
  let st ← get
  modifyClient win fun c => { c with isurgent := urg }
  X11.setWMHintsUrgency st.dpy win urg

def updateNumlockMask : DwmM Unit := do
  let st ← get
  let nlKc ← X11.keysymToKeycode st.dpy X11.XK_Num_Lock
  let (maxK, modmap) ← X11.getModifierMapping st.dpy
  let mask := Pure.computeNumlockMask nlKc.toUInt8 maxK.toNat modmap
  modify fun s => { s with numlockmask := mask }

def grabButtons (win : X11.Window) (focused : Bool) : DwmM Unit := do
  updateNumlockMask
  let st ← get
  let nl := st.numlockmask
  let modifiers : Array UInt32 := #[0, X11.LockMask, nl, nl ||| X11.LockMask]
  X11.ungrabButton st.dpy X11.anyButton X11.anyModifier win
  if !focused then
    X11.grabButton st.dpy X11.anyButton X11.anyModifier win X11.buttonMask.toUInt32 false
  for b in Config.buttons do
    if b.click == .clientWin then
      for m in modifiers do
        X11.grabButton st.dpy b.button (b.mask ||| m) win X11.buttonMask.toUInt32 true

def grabKeys : DwmM Unit := do
  updateNumlockMask
  let st ← get
  let nl := st.numlockmask
  let modifiers : Array UInt32 := #[0, X11.LockMask, nl, nl ||| X11.LockMask]
  X11.ungrabKey st.dpy X11.anyKey X11.anyModifier st.root
  let (startCode, skip, syms) ← X11.getKeyboardMapping st.dpy
  if skip == 0 || syms.isEmpty then return
  let numCodes := syms.size / skip.toNat
  for idx in [0:numCodes] do
    let k := startCode + idx.toUInt32
    let ks := syms.getD (idx * skip.toNat) 0
    for kb in Config.keys do
      if kb.keysym == ks then
        for m in modifiers do
          X11.grabKey st.dpy k (kb.mod ||| m) st.root

def unfocus (win? : Option X11.Window) (resetFocus : Bool) : DwmM Unit := do
  let some win := win? | return
  let st ← get
  grabButtons win false
  X11.setWindowBorder st.dpy win st.schemes.norm.borderPixel
  if resetFocus then
    X11.setInputFocus st.dpy st.root
    X11.deleteProperty st.dpy st.root st.netatoms.activeWindow

def focus (win? : Option X11.Window) : DwmM Unit := do
  let st ← get
  let some selm := st.mons[st.selmon]? | return
  let mut target? := win?
  let needFallback :=
    match target? with
    | none => true
    | some w =>
      match st.clients[w]? with
      | none => true
      | some c =>
        match st.mons[c.mon]? with
        | some cm => !isClientVisible c cm
        | none => true
  if needFallback then
    target? := selm.stack.find? fun sw =>
      match st.clients[sw]? with
      | some c => isClientVisible c selm
      | none => false

  if let some prevSel := selm.sel then
    if some prevSel != target? then
      unfocus (some prevSel) false

  match target? with
  | some w =>
    let st ← get
    let some c := st.clients[w]? | return
    if c.mon != st.selmon then
      modify fun s => { s with selmon := c.mon }
    if c.isurgent then
      setUrgent w false
    detachStack w c.mon
    attachStack w c.mon
    grabButtons w true
    X11.setWindowBorder st.dpy w st.schemes.sel.borderPixel
    setFocus w
  | none =>
    X11.setInputFocus st.dpy st.root
    X11.deleteProperty st.dpy st.root st.netatoms.activeWindow

  let curSelMon := (← get).selmon
  modifyMon curSelMon fun m => { m with sel := target? }
  if let some m2 ← getMon? curSelMon then
    if m2.curLayout == .monocle then
      arrangeMon curSelMon
  drawBars

def setFullscreen (win : X11.Window) (fs : Bool) : DwmM Unit := do
  let st ← get
  let some c := st.clients[win]? | return
  if fs && !c.isfullscreen then
    X11.changePropAtoms st.dpy win st.netatoms.wmState false #[st.netatoms.wmFullscreen]
    modifyClient win fun cl => {
      cl with
      isfullscreen := true
      oldstate := cl.isfloating
      oldbw := cl.bw
      bw := 0
      isfloating := true
    }
    if let some m ← getMon? c.mon then
      resizeClient win m.mx m.my m.mw m.mh
    X11.raiseWindow st.dpy win
  else if !fs && c.isfullscreen then
    X11.changePropAtoms st.dpy win st.netatoms.wmState false #[]
    modifyClient win fun cl => {
      cl with
      isfullscreen := false
      isfloating := cl.oldstate
      bw := cl.oldbw
      x := cl.oldx, y := cl.oldy, w := cl.oldw, h := cl.oldh
    }
    if let some c2 ← getClient? win then
      resizeClient win c2.x c2.y c2.w c2.h
      arrange (some c2.mon)

def updateTitle (win : X11.Window) : DwmM Unit := do
  let st ← get
  let netName ← X11.getTextProp st.dpy win st.netatoms.wmName
  let name ←
    match netName with
    | some s =>
      if !s.isEmpty then pure s
      else
        match ← X11.getTextProp st.dpy win X11.XA_WM_NAME with
        | some s2 => pure s2
        | none => pure ""
    | none =>
      match ← X11.getTextProp st.dpy win X11.XA_WM_NAME with
      | some s => pure s
      | none => pure ""
  let finalName := if name.isEmpty then "broken" else name
  modifyClient win fun c => { c with name := finalName }

def updateWindowType (win : X11.Window) : DwmM Unit := do
  let st ← get
  let state ← X11.getAtomProp st.dpy win st.netatoms.wmState X11.XA_ATOM
  let wtype ← X11.getAtomProp st.dpy win st.netatoms.wmWindowType X11.XA_ATOM
  if state == st.netatoms.wmFullscreen then
    setFullscreen win true
  if wtype == st.netatoms.wmWindowTypeDialog then
    modifyClient win fun c => { c with isfloating := true }

def updateWMHints (win : X11.Window) : DwmM Unit := do
  let st ← get
  let some (flags, input) ← X11.getWMHints st.dpy win | return
  if (← getClient? win).isNone then return
  let selWin := (← getSelMon?).bind (·.sel)
  if selWin == some win && (flags &&& X11.XUrgencyHint) != 0 then
    X11.setWMHintsUrgency st.dpy win false
  else
    modifyClient win fun cl => { cl with isurgent := (flags &&& X11.XUrgencyHint) != 0 }
  let neverFocus := if (flags &&& X11.InputHint) != 0 then !input else false
  modifyClient win fun cl => { cl with neverfocus := neverFocus }

def updateClientList : DwmM Unit := do
  let st ← get
  X11.deleteProperty st.dpy st.root st.netatoms.clientList
  for m in st.mons do
    for w in m.clients do
      X11.changePropWindow st.dpy st.root st.netatoms.clientList true w

def applyRules (win : X11.Window) : DwmM Unit := do
  let st ← get
  let some c := st.clients[win]? | return
  let some m := st.mons[c.mon]? | return
  let (clsRaw, instRaw) ← X11.getClassHint st.dpy win
  let cls := if clsRaw.isEmpty then "broken" else clsRaw
  let inst := if instRaw.isEmpty then "broken" else instRaw
  let res := Pure.applyRulesPure Config.rules cls inst c.name
    m.curTagset Config.tagMask Config.spTagMask
  let targetMon :=
    match res.targetMonNum with
    | some num =>
      match st.mons.findIdx? (·.num == num) with
      | some idx => idx
      | none => c.mon
    | none => c.mon
  let some tm := st.mons[targetMon]? | return
  let finalTags :=
    if res.hasRuleTags then res.tags
    else tm.curTagset &&& (~~~Config.spTagMask)
  let effBw :=
    if res.isFloating then res.floatBorderPx.getD c.bw else c.bw
  let cw := Pure.clientWidth c.w effBw
  let ch := Pure.clientHeight c.h effBw
  let mut nx := c.x
  let mut ny := c.y
  let mut nw := c.w
  let mut nh := c.h
  if (finalTags &&& Config.spTagMask) != 0 && res.isFloating then
    nx := tm.wx + (tm.ww / 2 - cw / 2)
    ny := tm.wy + (tm.wh / 2 - ch / 2)
  if res.isFloating then
    if let some fx := res.floatX then nx := tm.mx + fx
    if let some fy := res.floatY then ny := tm.my + fy
    if let some fw := res.floatW then nw := fw
    if let some fh := res.floatH then nh := fh
  modifyClient win fun cl => {
    cl with
    isfloating := res.isFloating
    tags := finalTags
    x := nx, y := ny, w := nw, h := nh
    mon := targetMon
    floatborderpx := res.floatBorderPx.getD cl.floatborderpx
    hasfloatbw := res.floatBorderPx.isSome || cl.hasfloatbw
  }

def manage (win : X11.Window) (wa : X11.WindowAttributes) : DwmM Unit := do
  let st ← get
  let trans? ← X11.getTransientForHint st.dpy win
  let parentClient? := trans?.bind (st.clients[·]?)
  let initMon := match parentClient? with | some t => t.mon | none => st.selmon
  let initTags := match parentClient? with | some t => t.tags | none => 0
  let c : Client := {
    win
    x := wa.x, oldx := wa.x
    y := wa.y, oldy := wa.y
    w := wa.width, oldw := wa.width
    h := wa.height, oldh := wa.height
    oldbw := wa.borderWidth
    bw := Config.borderpx
    mon := initMon
    tags := initTags
  }
  setClient c
  updateTitle win
  if parentClient?.isNone then
    applyRules win
  let some c ← getClient? win | return
  let some m ← getMon? c.mon | return
  let initBw := c.effectiveBorderWidth
  let mut cx := c.x
  let mut cy := c.y
  if cx + Pure.clientWidth c.w initBw > m.wx + m.ww then
    cx := m.wx + m.ww - Pure.clientWidth c.w initBw
  if cy + Pure.clientHeight c.h initBw > m.wy + m.wh then
    cy := m.wy + m.wh - Pure.clientHeight c.h initBw
  cx := Util.maxInt cx m.wx
  cy := Util.maxInt cy m.wy
  modifyClient win fun cl => { cl with x := cx, y := cy, bw := Config.borderpx }

  X11.configureWindow st.dpy win X11.CWBorderWidth 0 0 0 0 (Int32.ofInt initBw) X11.noneWin 0
  X11.setWindowBorder st.dpy win st.schemes.norm.borderPixel
  if let some c1 ← getClient? win then
    configure c1
  updateWindowType win
  updateSizeHints win
  updateWMHints win
  X11.selectInput st.dpy win
    (X11.EnterWindowMask ||| X11.FocusChangeMask ||| X11.PropertyChangeMask ||| X11.StructureNotifyMask)
  grabButtons win false
  let some c2 ← getClient? win | return
  let isFloat ←
    if !c2.isfloating then do
      let f := trans?.isSome || c2.isfixed
      modifyClient win fun cl => { cl with isfloating := f, oldstate := f }
      pure f
    else
      pure true
  if let some c3 ← getClient? win then
    let curBw := c3.effectiveBorderWidth
    if curBw != initBw then
      X11.configureWindow st.dpy win X11.CWBorderWidth 0 0 0 0 (Int32.ofInt curBw) X11.noneWin 0
      configure c3
  if isFloat then
    X11.raiseWindow st.dpy win
  attach win c2.mon
  attachStack win c2.mon
  X11.changePropWindow st.dpy st.root st.netatoms.clientList true win
  X11.moveResizeWindow st.dpy win
    (Int32.ofInt (c2.x + 2 * st.sw)) (Int32.ofInt c2.y)
    (Util.maxInt 1 c2.w).toNat.toUInt32 (Util.maxInt 1 c2.h).toNat.toUInt32
  setClientState win X11.NormalState
  if c2.mon == st.selmon then
    if let some sm ← getSelMon? then
      unfocus sm.sel false
  modifyMon c2.mon fun mon => { mon with sel := some win }
  arrange (some c2.mon)
  X11.mapWindow st.dpy win
  focus none

def unmanage (win : X11.Window) (destroyed : Bool) : DwmM Unit := do
  let st ← get
  let some c := st.clients[win]? | return
  detach win c.mon
  detachStack win c.mon
  if !destroyed then
    X11.grabServer st.dpy
    X11.setErrorHandlerMode 2
    X11.selectInput st.dpy win X11.NoEventMask
    X11.configureWindow st.dpy win X11.CWBorderWidth 0 0 0 0 (Int32.ofInt c.oldbw) X11.noneWin 0
    X11.ungrabButton st.dpy X11.anyButton X11.anyModifier win
    setClientState win X11.WithdrawnState
    X11.sync st.dpy false
    X11.setErrorHandlerMode 1
    X11.ungrabServer st.dpy
  modify fun s => { s with clients := s.clients.erase win }
  focus none
  updateClientList
  arrange (some c.mon)

def sendMon (win : X11.Window) (targetMon : MonId) : DwmM Unit := do
  let st ← get
  let some c := st.clients[win]? | return
  let some tm := st.mons[targetMon]? | return
  if c.mon == targetMon then return
  unfocus (some win) true
  detach win c.mon
  detachStack win c.mon
  modifyClient win fun cl => { cl with mon := targetMon, tags := tm.curTagset }
  attach win targetMon
  attachStack win targetMon
  if c.isfullscreen then
    resizeClient win tm.mx tm.my tm.mw tm.mh (preserveOld := true)
  focus none
  arrange none

def updateSystrayIconGeom (win : X11.Window) (w h : Int) : DwmM Unit := do
  let st ← get
  let bh := st.bh
  let some ic0 := st.systrayIcons.find? (·.win == win) | return
  let some m := st.mons[ic0.mon]?.orElse (fun _ => st.mons[st.selmon]?) | return
  let mut nw :=
    if w == h then bh
    else if h == bh then w
    else if h != 0 then Util.floatToNonnegInt (Float.ofInt bh * (Float.ofInt w / Float.ofInt h))
    else bh
  let mut nh := bh
  let (_, _, _, hw, hh) := Pure.applySizeHintsPure ic0 m st.sw st.sh st.bh
    Config.resizehints m.curLayout.hasArrange ic0.x ic0.y nw nh false
  nw := hw
  nh := hh
  if nh > bh then
    nw := if nw == nh then bh else if nh != 0 then Util.floatToNonnegInt (Float.ofInt bh * (Float.ofInt nw / Float.ofInt nh)) else bh
    nh := bh
  nw := Util.maxInt 1 nw
  nh := Util.maxInt 1 nh
  modify fun s =>
    { s with systrayIcons := s.systrayIcons.map fun ic => if ic.win == win then { ic with w := nw, h := nh } else ic }

def updateSystrayIconState (win : X11.Window) (atom : X11.Atom) : DwmM Unit := do
  let st ← get
  if !Config.showsystray || atom != st.xatoms.xembedInfo then return
  let some ic := st.systrayIcons.find? (·.win == win) | return
  let some flags ← X11.getXembedInfoFlags st.dpy win st.xatoms.xembedInfo | return
  let some trayWin := st.systrayWin | return
  if (flags &&& X11.XEMBED_MAPPED) != 0 && ic.tags == 0 then
    modify fun s => { s with systrayIcons := s.systrayIcons.map fun x => if x.win == win then { x with tags := 1 } else x }
    X11.mapRaised st.dpy win
    setClientState win X11.NormalState
    let _ ← sendEvent win st.xatoms.xembed X11.StructureNotifyMask X11.currentTime X11.XEMBED_WINDOW_ACTIVATE 0 trayWin X11.XEMBED_EMBEDDED_VERSION
  else if (flags &&& X11.XEMBED_MAPPED) == 0 && ic.tags != 0 then
    modify fun s => { s with systrayIcons := s.systrayIcons.map fun x => if x.win == win then { x with tags := 0 } else x }
    X11.unmapWindow st.dpy win
    setClientState win X11.WithdrawnState
    let _ ← sendEvent win st.xatoms.xembed X11.StructureNotifyMask X11.currentTime X11.XEMBED_WINDOW_DEACTIVATE 0 trayWin X11.XEMBED_EMBEDDED_VERSION

def removeSystrayIcon (win : X11.Window) : DwmM Unit := do
  if !Config.showsystray then return
  modify fun s => { s with systrayIcons := s.systrayIcons.filter (·.win != win) }

def updateSystray : DwmM Unit := do
  if !Config.showsystray then return
  let some mid ← systrayToMon none | return
  let st ← get
  let some m := st.mons[mid]? | return
  let mut x := m.mx + m.mw
  if Config.systrayonleft != 0 then
    let stW ← textW st.stext
    let sw := stW - st.lrpad + Config.systrayspacing
    x := x - sw - st.lrpad / 2

  let trayWin ← match st.systrayWin with
    | some tw => pure tw
    | none =>
      let tw ← X11.createSimpleWindow st.dpy st.root
        (Int32.ofInt x) (Int32.ofInt m.barY) 1 st.bh.toNat.toUInt32 0 0 st.schemes.sel.bgPixel
      X11.changePropCardinal st.dpy tw st.netatoms.systemTrayOrientation st.netatoms.systemTrayOrientationHorz
      X11.changeWindowSystrayAttrs st.dpy tw
        (X11.ButtonPressMask ||| X11.ExposureMask ||| X11.SubstructureNotifyMask)
        true st.schemes.norm.bgPixel
      X11.mapRaised st.dpy tw
      X11.setSelectionOwner st.dpy st.netatoms.systemTray tw
      let owner ← X11.getSelectionOwner st.dpy st.netatoms.systemTray
      if owner == tw then
        let _ ← sendEvent st.root st.xatoms.manager X11.StructureNotifyMask X11.currentTime st.netatoms.systemTray tw 0 0
        X11.sync st.dpy false
        modify fun s => { s with systrayWin := some tw }
        pure tw
      else
        IO.eprintln "dwm: unable to obtain system tray."
        X11.destroyWindow st.dpy tw
        return

  let mut w : Int := 0
  let mut updatedIcons : List Client := []
  for ic in (← get).systrayIcons do
    if ic.tags != 0 then
      X11.changeWindowBackPixel st.dpy ic.win st.schemes.norm.bgPixel
      X11.mapRaised st.dpy ic.win
      w := w + Config.systrayspacing
      let ix := w
      X11.moveResizeWindow st.dpy ic.win (Int32.ofInt ix) 0 ic.w.toNat.toUInt32 ic.h.toNat.toUInt32
      w := w + ic.w
      updatedIcons := updatedIcons ++ [{ ic with x := ix, mon := mid }]
    else
      updatedIcons := updatedIcons ++ [{ ic with mon := mid }]
  modify fun s => { s with systrayIcons := updatedIcons }

  let finalW := if w != 0 then w + Config.systrayspacing else 1
  x := x - finalW
  X11.moveResizeWindow st.dpy trayWin (Int32.ofInt x) (Int32.ofInt m.barY) finalW.toNat.toUInt32 st.bh.toNat.toUInt32
  let mask :=
    if m.barwin != X11.noneWin then
      X11.CWX ||| X11.CWY ||| X11.CWWidth ||| X11.CWHeight ||| X11.CWSibling ||| X11.CWStackMode
    else
      X11.CWX ||| X11.CWY ||| X11.CWWidth ||| X11.CWHeight
  X11.configureWindow st.dpy trayWin mask (Int32.ofInt x) (Int32.ofInt m.barY)
    (Int32.ofInt finalW) (Int32.ofInt st.bh) 0 m.barwin X11.Above
  X11.mapWindow st.dpy trayWin
  X11.setForeground st.dpy st.drw.gc st.schemes.norm.bgPixel
  X11.fillRectangle st.dpy trayWin st.drw.gc 0 0 finalW.toNat.toUInt32 st.bh.toNat.toUInt32
  X11.sync st.dpy false

private def syncSystrayAfterMonSwitch : DwmM Unit := do
  if Config.showsystray && Config.systraypinning == 0 then
    updateSystray

def updateStatus : DwmM Unit := do
  let st ← get
  let text ←
    match ← X11.getTextProp st.dpy st.root X11.XA_WM_NAME with
    | some s => pure s
    | none => pure s!"dwm-{Util.version}"
  modify fun s => { s with stext := text }
  drawBar st.selmon
  updateSystray

def updateBars : DwmM Unit := do
  let st ← get
  let stMon? ← systrayToMon none
  for mid in [0:st.mons.size] do
    let some m ← getMon? mid | continue
    if m.barwin != X11.noneWin then continue
    let mut w := m.ww
    if Config.showsystray && stMon? == some mid && Config.systrayonleft == 0 then
      let stw ← getSystrayWidth
      w := w - stw
    let rw := Util.maxInt 1 w
    let bw ← X11.createBarWindow st.dpy st.screen st.root
      (Int32.ofInt m.wx) (Int32.ofInt m.barY) rw.toNat.toUInt32 st.bh.toNat.toUInt32
    X11.defineCursor st.dpy bw st.cursors.normal
    if Config.showsystray && stMon? == some mid then
      if let some tw := (← get).systrayWin then
        X11.mapRaised st.dpy tw
    X11.mapRaised st.dpy bw
    X11.setClassHint st.dpy bw "dwm" "dwm"
    modifyMon mid fun mon => { mon with barwin := bw }

def updateGeom : DwmM Bool := do
  let st ← get
  let mut dirty := false
  let xineramaRects? ← do
    match ← X11.xineramaQueryScreens st.dpy with
    | some rawRects =>
      let rects := (Pure.uniqueRects rawRects).filter fun r => r.w > 0 && r.h > 0
      pure (if rects.isEmpty then none else some rects)
    | none => pure none
  match xineramaRects? with
  | some rects =>
    let nn := rects.size
    let n := st.mons.size
    if nn > n then
      for i in [n:nn] do
        let m := createMon i (Int.ofNat i)
        modify fun s => { s with mons := s.mons.push m }
    for h : i in [0:nn] do
      let r := rects[i]
      if let some m ← getMon? i then
        if i >= n || r.x.toInt != m.mx || r.y.toInt != m.my ||
            r.w.toInt != m.mw || r.h.toInt != m.mh then
          dirty := true
          modifyMon i fun mon => {
            mon with
            num := Int.ofNat i
            mx := r.x.toInt, wx := r.x.toInt
            my := r.y.toInt, wy := r.y.toInt
            mw := r.w.toInt, ww := r.w.toInt
            mh := r.h.toInt, wh := r.h.toInt
          }
          updateBarPos i
    if n > nn then
      for i in [nn:n] do
        dirty := true
        if let some m ← getMon? i then
          for cw in m.clients do
            detachStack cw i
            modifyClient cw fun c => { c with mon := 0 }
            attach cw 0
            attachStack cw 0
          if m.barwin != X11.noneWin then
            X11.unmapWindow st.dpy m.barwin
            X11.destroyWindow st.dpy m.barwin
      modify fun s => {
        s with
        mons := s.mons.extract 0 nn
        systrayIcons := s.systrayIcons.map fun ic => if ic.mon >= nn then { ic with mon := 0 } else ic
      }
  | none =>
    if st.mons.isEmpty then
      modify fun s => { s with mons := #[createMon 0 0] }
    else if st.mons.size > 1 then
      for i in [1:st.mons.size] do
        dirty := true
        if let some m ← getMon? i then
          for cw in m.clients do
            detachStack cw i
            modifyClient cw fun c => { c with mon := 0 }
            attach cw 0
            attachStack cw 0
          if m.barwin != X11.noneWin then
            X11.unmapWindow st.dpy m.barwin
            X11.destroyWindow st.dpy m.barwin
      modify fun s => {
        s with
        mons := s.mons.extract 0 1
        systrayIcons := s.systrayIcons.map fun ic => if ic.mon >= 1 then { ic with mon := 0 } else ic
      }
    if let some m0 ← getMon? 0 then
      if m0.mx != 0 || m0.my != 0 || m0.mw != st.sw || m0.mh != st.sh then
        dirty := true
        modifyMon 0 fun mon => {
          mon with
          mx := 0, wx := 0
          my := 0, wy := 0
          mw := st.sw, ww := st.sw
          mh := st.sh, wh := st.sh
        }
        updateBarPos 0
  if dirty then
    modify fun s => { s with selmon := 0, lastMotionMon := none }
    let wm ← winToMon (← get).root
    modify fun s => { s with selmon := wm }
  return dirty

private def toggleFloatingWin (win : X11.Window) : DwmM Unit := do
  let st ← get
  let some c := st.clients[win]? | return
  if c.isfullscreen then return
  let oldEffBw := c.effectiveBorderWidth
  let newF := !c.isfloating || c.isfixed
  modifyClient win fun cl => { cl with isfloating := newF }
  if let some c' ← getClient? win then
    if newF || c'.effectiveBorderWidth != oldEffBw then
      let (_, nx, ny, nw, nh) ← applySizeHints win c'.x c'.y c'.w c'.h false
      resizeClient win nx ny nw nh
  arrange (some c.mon)

mutual

partial def runAction (act : Action) (tagArg? : Option UInt32 := none) : DwmM Unit := do
  let st ← get
  match act with
  | .spawn cmd isDmenu =>
    let finalCmd :=
      if isDmenu then
        let num := match st.mons[st.selmon]? with | some m => m.num | none => 0
        Config.dmenuCmd num
      else cmd
    X11.spawn st.dpy finalCmd
  | .toggleScratch idx =>
    let some sp := Config.scratchpads[idx]? | return
    let some m := st.mons[st.selmon]? | return
    let scratchTag := Config.spTag idx
    let found? := m.clients.find? fun cw =>
      match st.clients[cw]? with | some c => (c.tags &&& scratchTag) != 0 | none => false
    match found? with
    | some cw =>
      let newTagset := m.curTagset ^^^ scratchTag
      if newTagset != 0 then
        modifyMon st.selmon fun mon => mon.setCurTagset newTagset
        focus none
        arrange (some st.selmon)
      let st2 ← get
      if let (some c, some m2) := (st2.clients[cw]?, st2.mons[st2.selmon]?) then
        if isClientVisible c m2 then
          focus (some cw)
          restack st2.selmon
    | none =>
      modifyMon st.selmon fun mon => mon.setCurTagset (mon.curTagset ||| scratchTag)
      X11.spawn st.dpy sp.cmd
  | .focusStack delta =>
    let some m := st.mons[st.selmon]? | return
    let some selWin := m.sel | return
    let some selC := st.clients[selWin]? | return
    if selC.isfullscreen && Config.lockfullscreen then return
    let visible := m.clients.filter fun cw =>
      match st.clients[cw]? with | some c => isClientVisible c m | none => false
    if let some nextW := Pure.selectFocusStack visible selWin delta then
      focus (some nextW)
      restack st.selmon
  | .incNmaster delta =>
    let some m := st.mons[st.selmon]? | return
    let newN := Util.maxInt (m.nmaster + delta) 0
    let mut pt := m.pertag
    let curTs := m.curTagset
    for i in [0:Config.tags.size] do
      if (curTs &&& ((1 : UInt32) <<< i.toUInt32)) != 0 then
        pt := pt.setNmaster (i + 1) newN
    if pt.curTag == 0 then
      pt := pt.setNmaster 0 newN
    modifyMon st.selmon fun mon => { mon with nmaster := newN, pertag := pt }
    arrange (some st.selmon)
  | .setMfact delta =>
    let some m := st.mons[st.selmon]? | return
    if !m.curLayout.hasArrange then return
    let f :=
      if delta == 0.0 then Config.mfact
      else if delta < 1.0 then delta + m.mfact
      else delta - 1.0
    if !f.isFinite || f < 0.05 || f > 0.95 then return
    let mut pt := m.pertag
    let curTs := m.curTagset
    for i in [0:Config.tags.size] do
      if (curTs &&& ((1 : UInt32) <<< i.toUInt32)) != 0 then
        pt := pt.setMfact (i + 1) f
    if pt.curTag == 0 then
      pt := pt.setMfact 0 f
    modifyMon st.selmon fun mon => { mon with mfact := f, pertag := pt }
    arrange (some st.selmon)
  | .zoom =>
    let some m := st.mons[st.selmon]? | return
    if !m.curLayout.hasArrange then return
    let some selWin := m.sel | return
    let some selC := st.clients[selWin]? | return
    if selC.isfloating then return
    let tiled := nextTiled m m.clients st.clients
    let popTarget? :=
      match tiled with
      | w1 :: w2 :: _ => if w1 == selWin then some w2 else some selWin
      | [w1] => if w1 == selWin then none else some selWin
      | [] => none
    if let some pw := popTarget? then
      detach pw st.selmon
      attach pw st.selmon
      focus (some pw)
      arrange (some st.selmon)
  | .view rawTags =>
    let t := if rawTags == 0 then tagArg?.getD 0 else rawTags
    let masked := t &&& Config.tagMask
    let some m := st.mons[st.selmon]? | return
    if masked == m.curTagset then return
    let newSeltags := !m.seltags
    let mut m' := { m with seltags := newSeltags }
    if masked != 0 then
      m' := m'.setCurTagset masked
    let pt := Pure.pertagOnView m'.pertag t masked Config.tags.size
    let cur := pt.curTag
    let sellt' := pt.getSellt cur
    let pair := pt.getLtPair cur
    m' := m'.setLayouts sellt' pair
    m' := { m' with pertag := pt, nmaster := pt.getNmaster cur, mfact := pt.getMfact cur }
    modifyMon st.selmon (fun _ => m')
    focus none
    arrange (some st.selmon)
  | .toggleView rawTags =>
    let t := if rawTags == 0 then tagArg?.getD 0 else rawTags
    let some m := st.mons[st.selmon]? | return
    let newTagset := m.curTagset ^^^ (t &&& Config.tagMask)
    if newTagset == 0 then return
    let pt := Pure.pertagOnToggleView m.pertag newTagset Config.tags.size
    let cur := pt.curTag
    let sellt' := pt.getSellt cur
    let pair := pt.getLtPair cur
    let mut m' := m.setCurTagset newTagset
    m' := m'.setLayouts sellt' pair
    m' := { m' with pertag := pt, nmaster := pt.getNmaster cur, mfact := pt.getMfact cur }
    modifyMon st.selmon (fun _ => m')
    focus none
    arrange (some st.selmon)
  | .tag rawTags =>
    let t := if rawTags == 0 then tagArg?.getD 0 else rawTags
    let some m := st.mons[st.selmon]? | return
    if let some selWin := m.sel then
      if (t &&& Config.tagMask) != 0 then
        modifyClient selWin fun c => { c with tags := t &&& Config.tagMask }
        focus none
        arrange (some st.selmon)
  | .toggleTag rawTags =>
    let t := if rawTags == 0 then tagArg?.getD 0 else rawTags
    let some m := st.mons[st.selmon]? | return
    let some selWin := m.sel | return
    let some c := st.clients[selWin]? | return
    let newTags := c.tags ^^^ (t &&& Config.tagMask)
    if newTags != 0 then
      modifyClient selWin fun cl => { cl with tags := newTags }
      focus none
      arrange (some st.selmon)
  | .killClient =>
    let some m := st.mons[st.selmon]? | return
    let some selWin := m.sel | return
    let sent ← sendEvent selWin st.wmatoms.delete X11.NoEventMask st.wmatoms.delete X11.currentTime 0 0 0
    if !sent then
      X11.grabServer st.dpy
      X11.setErrorHandlerMode 2
      X11.setCloseDownDestroyAll st.dpy
      X11.killClient st.dpy selWin
      X11.sync st.dpy false
      X11.setErrorHandlerMode 1
      X11.ungrabServer st.dpy
  | .setLayout kind? =>
    let some m := st.mons[st.selmon]? | return
    let mut sellt := m.sellt
    if match kind? with | none => true | some k => k != m.curLayout then
      sellt := !sellt
    let mut m' := { m with sellt }
    if let some k := kind? then
      m' := m'.setCurLayout k
    let curLt := m'.curLayout
    let mut pt := m'.pertag
    let curTs := m'.curTagset
    for i in [0:Config.tags.size] do
      if (curTs &&& ((1 : UInt32) <<< i.toUInt32)) != 0 then
        pt := (pt.setLtAt (i + 1) sellt curLt).setSellt (i + 1) sellt
    if pt.curTag == 0 then
      pt := (pt.setLtAt 0 sellt curLt).setSellt 0 sellt
    modifyMon st.selmon fun _ => { m' with ltsymbol := curLt.symbol, pertag := pt }
    if m.sel.isSome then arrange (some st.selmon) else drawBar st.selmon
  | .toggleBar =>
    let mid := st.selmon
    let some m0 := st.mons[mid]? | return
    let showB := !m0.showbar
    modifyMon mid fun mon => { mon with showbar := showB }
    updateBarPos mid
    resizeBarWin mid
    if Config.showsystray && (← systrayToMon (some mid)) == some mid then
      if let some tw := (← get).systrayWin then
        if let some m ← getMon? mid then
          X11.configureWindow st.dpy tw X11.CWY 0 (Int32.ofInt m.barY) 0 0 0 X11.noneWin 0
    arrange (some mid)
  | .toggleFloating =>
    let some m := st.mons[st.selmon]? | return
    let some selWin := m.sel | return
    toggleFloatingWin selWin
  | .toggleFullscr =>
    let some m := st.mons[st.selmon]? | return
    if let some selWin := m.sel then
      if let some c := st.clients[selWin]? then
        setFullscreen selWin (!c.isfullscreen)
  | .fullscreen =>
    let some m := st.mons[st.selmon]? | return
    if m.showbar then
      modify fun s => { s with lastLayout := m.curLayout }
      runAction (.setLayout (some .monocle))
    else
      runAction (.setLayout (some st.lastLayout))
    runAction .toggleBar
  | .toggleSticky =>
    let some m := st.mons[st.selmon]? | return
    if let some selWin := m.sel then
      modifyClient selWin fun c => { c with issticky := !c.issticky }
      arrange (some st.selmon)
  | .focusMon dir =>
    if st.mons.size <= 1 then return
    let target ← dirToMon dir
    if target == st.selmon then return
    if let some m := st.mons[st.selmon]? then
      unfocus m.sel false
    modify fun s => { s with selmon := target }
    focus none
    syncSystrayAfterMonSwitch
  | .tagMon dir =>
    if st.mons.size <= 1 then return
    let some m := st.mons[st.selmon]? | return
    let some selWin := m.sel | return
    let target ← dirToMon dir
    sendMon selWin target
  | .moveMouse =>
    let some m := st.mons[st.selmon]? | return
    let some selWin := m.sel | return
    let some c0 := st.clients[selWin]? | return
    if c0.isfullscreen then return
    restack st.selmon
    let ocx := c0.x
    let ocy := c0.y
    let ok ← X11.grabPointer st.dpy st.root X11.mouseMask st.cursors.move
    if !ok then return
    let some (px, py) ← X11.queryPointer st.dpy st.root
      | X11.ungrabPointer st.dpy; return
    let mut lastTime : X11.Time := 0
    let mask := X11.mouseMask ||| X11.ExposureMask ||| X11.SubstructureRedirectMask
    while true do
      let ev ← X11.maskEvent st.dpy mask
      match ev with
      | .buttonRelease _ _ _ _ _ => break
      | .configureRequest .. | .expose .. | .mapRequest .. => handleEvent ev
      | .motionNotify _ mx my _ _ t =>
        if Pure.shouldThrottleMotion lastTime t Config.refreshrate then continue
        lastTime := t
        let stNow ← get
        let some c := stNow.clients[selWin]? | break
        let some sm := stNow.mons[stNow.selmon]? | break
        let mut nx := ocx + (mx - px.toInt)
        let mut ny := ocy + (my - py.toInt)
        let bw := c.effectiveBorderWidth
        let cw := Pure.clientWidth c.w bw
        let ch := Pure.clientHeight c.h bw
        if Int.natAbs (sm.wx - nx) < Config.snap.toNat then nx := sm.wx
        else if Int.natAbs ((sm.wx + sm.ww) - (nx + cw)) < Config.snap.toNat then nx := sm.wx + sm.ww - cw
        if Int.natAbs (sm.wy - ny) < Config.snap.toNat then ny := sm.wy
        else if Int.natAbs ((sm.wy + sm.wh) - (ny + ch)) < Config.snap.toNat then ny := sm.wy + sm.wh - ch
        let ltHasArrange := sm.curLayout.hasArrange
        if !c.isfloating && ltHasArrange &&
            (Int.natAbs (nx - c.x) > Config.snap.toNat || Int.natAbs (ny - c.y) > Config.snap.toNat) then
          toggleFloatingWin selWin
        let some cNow ← getClient? selWin | break
        if !ltHasArrange || cNow.isfloating then
          resize selWin nx ny cNow.w cNow.h true
      | _ => pure ()
    X11.ungrabPointer st.dpy
    if let some cEnd ← getClient? selWin then
      let targetMon ← rectToMon cEnd.x cEnd.y cEnd.w cEnd.h
      if targetMon != (← get).selmon then
        sendMon selWin targetMon
        if let some oldSm ← getSelMon? then
          unfocus oldSm.sel false
        modify fun s => { s with selmon := targetMon }
        focus none
        syncSystrayAfterMonSwitch
  | .resizeMouse =>
    let some m := st.mons[st.selmon]? | return
    let some selWin := m.sel | return
    let some c0 := st.clients[selWin]? | return
    if c0.isfullscreen then return
    restack st.selmon
    let ocx := c0.x
    let ocy := c0.y
    let ok ← X11.grabPointer st.dpy st.root X11.mouseMask st.cursors.resize
    if !ok then return
    let bw0 := c0.effectiveBorderWidth
    X11.warpPointer st.dpy selWin (Int32.ofInt (c0.w + bw0 - 1)) (Int32.ofInt (c0.h + bw0 - 1))
    let mut lastTime : X11.Time := 0
    let mask := X11.mouseMask ||| X11.ExposureMask ||| X11.SubstructureRedirectMask
    while true do
      let ev ← X11.maskEvent st.dpy mask
      match ev with
      | .buttonRelease _ _ _ _ _ => break
      | .configureRequest .. | .expose .. | .mapRequest .. => handleEvent ev
      | .motionNotify _ mx my _ _ t =>
        if Pure.shouldThrottleMotion lastTime t Config.refreshrate then continue
        lastTime := t
        let stNow ← get
        let some c := stNow.clients[selWin]? | break
        let some sm := stNow.mons[stNow.selmon]? | break
        let some cm := stNow.mons[c.mon]? | break
        let bw := c.effectiveBorderWidth
        let nw := Util.maxInt (mx - ocx - 2 * bw + 1) 1
        let nh := Util.maxInt (my - ocy - 2 * bw + 1) 1
        let ltHasArrange := sm.curLayout.hasArrange
        if cm.wx + nw >= sm.wx && cm.wx + nw <= sm.wx + sm.ww &&
           cm.wy + nh >= sm.wy && cm.wy + nh <= sm.wy + sm.wh then
          if !c.isfloating && ltHasArrange &&
              (Int.natAbs (nw - c.w) > Config.snap.toNat || Int.natAbs (nh - c.h) > Config.snap.toNat) then
            toggleFloatingWin selWin
        let some cNow ← getClient? selWin | break
        if !ltHasArrange || cNow.isfloating then
          resize selWin cNow.x cNow.y nw nh true
      | _ => pure ()
    if let some cEnd ← getClient? selWin then
      let bwEnd := cEnd.effectiveBorderWidth
      X11.warpPointer st.dpy selWin (Int32.ofInt (cEnd.w + bwEnd - 1)) (Int32.ofInt (cEnd.h + bwEnd - 1))
    X11.ungrabPointer st.dpy
    X11.drainEnterNotify st.dpy
    if let some cEnd ← getClient? selWin then
      let targetMon ← rectToMon cEnd.x cEnd.y cEnd.w cEnd.h
      if targetMon != (← get).selmon then
        sendMon selWin targetMon
        if let some oldSm ← getSelMon? then
          unfocus oldSm.sel false
        modify fun s => { s with selmon := targetMon }
        focus none
        syncSystrayAfterMonSwitch
  | .quit =>
    modify fun s => { s with running := false }

partial def handleEvent (ev : X11.XEvent) : DwmM Unit := do
  let st ← get
  match ev with
  | .buttonPress win bx _ button state =>
    let monId ← winToMon win
    if monId != st.selmon then
      if let some sm ← getSelMon? then
        unfocus sm.sel true
      modify fun s => { s with selmon := monId }
      focus none
      syncSystrayAfterMonSwitch
    let st ← get
    let some m := st.mons[st.selmon]? | return
    let mut click := ClickTarget.rootWin
    let mut tagMaskArg : UInt32 := 0
    if win == m.barwin then
      let mut occ : UInt32 := 0
      for cw in m.clients do
        if let some c := st.clients[cw]? then
          if c.tags != 255 then
            occ := occ ||| c.tags
      let mut x : Int := 0
      let mut i : Nat := 0
      let mut hitTag := false
      while h : i < Config.tags.size do
        let bit := (1 : UInt32) <<< i.toUInt32
        if (occ &&& bit) != 0 || (m.curTagset &&& bit) != 0 then
          x := x + (← textW Config.tags[i])
          if bx < x then
            hitTag := true
            break
        i := i + 1
      let ltW ← textW m.ltsymbol
      let stMon? ← systrayToMon (some st.selmon)
      let stw ←
        if Config.showsystray && stMon? == some st.selmon && Config.systrayonleft == 0 then
          getSystrayWidth
        else pure 0
      let stW ← textW st.stext
      if hitTag then
        click := .tagBar
        tagMaskArg := (1 : UInt32) <<< i.toUInt32
      else if bx < x + ltW then
        click := .ltSymbol
      else if bx > m.ww - stw - stW + st.lrpad - 2 then
        click := .statusText
      else
        click := .winTitle
    else if (← winToClient win).isSome then
      focus (some win)
      restack st.selmon
      X11.allowEventsReplayPointer st.dpy
      click := .clientWin
    let nl := (← get).numlockmask
    let cleanState := Pure.cleanMask nl state
    for b in Config.buttons do
      if b.click == click && b.button == button &&
          Pure.cleanMask nl b.mask == cleanState then
        let argOpt := if click == .tagBar then some tagMaskArg else none
        runAction b.action argOpt
  | .clientMessage win msgType fmt d0 d1 d2 _ _ =>
    if fmt != 32 then return
    if Config.showsystray && st.systrayWin == some win && msgType == st.netatoms.systemTrayOP then
      if d1 == X11.SYSTEM_TRAY_REQUEST_DOCK then
        if d2 == X11.noneWin then return
        if (← winToSystrayIcon d2).isSome then return
        let some trayWin := st.systrayWin | return
        if d2 == trayWin || d2 == st.root || d2 == st.wmcheckwin ||
            st.clients.contains d2 || st.mons.any (·.barwin == d2) then
          return
        let trayMon := (← systrayToMon none).getD st.selmon
        let wa? ← X11.getWindowAttributes st.dpy d2
        let (ww, wh, wbw) := match wa? with
          | some wa => (wa.width, wa.height, wa.borderWidth)
          | none => (st.bh, st.bh, 0)
        let icon0 : Client := {
          win := d2, mon := trayMon
          w := ww, oldw := ww, h := wh, oldh := wh, oldbw := wbw
          isfloating := true, tags := 1
        }
        let icon ← readSizeHints st.dpy d2 icon0
        modify fun s => { s with systrayIcons := icon :: s.systrayIcons }
        updateSystrayIconGeom d2 ww wh
        X11.addToSaveSet st.dpy d2
        X11.selectInput st.dpy d2 (X11.StructureNotifyMask ||| X11.PropertyChangeMask ||| X11.ResizeRedirectMask)
        X11.reparentWindow st.dpy d2 trayWin 0 0
        X11.changeWindowBackPixel st.dpy d2 st.schemes.norm.bgPixel
        let _ ← sendEvent d2 st.xatoms.xembed X11.StructureNotifyMask X11.currentTime X11.XEMBED_EMBEDDED_NOTIFY 0 trayWin X11.XEMBED_EMBEDDED_VERSION
        let _ ← sendEvent d2 st.xatoms.xembed X11.StructureNotifyMask X11.currentTime X11.XEMBED_FOCUS_IN 0 trayWin X11.XEMBED_EMBEDDED_VERSION
        let _ ← sendEvent d2 st.xatoms.xembed X11.StructureNotifyMask X11.currentTime X11.XEMBED_WINDOW_ACTIVATE 0 trayWin X11.XEMBED_EMBEDDED_VERSION
        let _ ← sendEvent d2 st.xatoms.xembed X11.StructureNotifyMask X11.currentTime X11.XEMBED_MODALITY_ON 0 trayWin X11.XEMBED_EMBEDDED_VERSION
        X11.sync st.dpy false
        drawBar trayMon
        updateSystray
        setClientState d2 X11.NormalState
      return
    let some c ← winToClient win | return
    if msgType == st.netatoms.wmState then
      if d1 == st.netatoms.wmFullscreen || d2 == st.netatoms.wmFullscreen then
        setFullscreen win (d0 == 1 || (d0 == 2 && !c.isfullscreen))
    else if msgType == st.netatoms.activeWindow then
      let selWin := (← getSelMon?).bind (·.sel)
      if selWin != some win && !c.isurgent then
        setUrgent win true
  | .configureNotify win _ _ w h =>
    if win == st.root then
      let sw' := Util.maxInt 1 w
      let sh' := Util.maxInt 1 h
      let dirty := st.sw != sw' || st.sh != sh'
      modify fun s => { s with sw := sw', sh := sh' }
      let geomChanged ← updateGeom
      if geomChanged || dirty then
        Drw.resize st.drw sw' st.bh
        updateBars
        let st2 ← get
        for mid in [0:st2.mons.size] do
          if let some m ← getMon? mid then
            for cw in m.clients do
              if let some c ← getClient? cw then
                if c.isfullscreen then
                  resizeClient cw m.mx m.my m.mw m.mh (preserveOld := true)
            resizeBarWin mid
        updateSystray
        focus none
        arrange none
  | .configureRequest win mask x y w h bw above detail =>
    if let some c ← winToClient win then
      if (mask &&& X11.CWBorderWidth) != 0 then
        if c.isfullscreen then
          configure c
        else
          modifyClient win fun cl => { cl with bw := Util.maxInt 0 bw }
      else
        let some m ← getMon? c.mon | return
        if !c.isfullscreen && (c.isfloating || !m.curLayout.hasArrange) then
          let mut oldx := c.oldx
          let mut oldy := c.oldy
          let mut oldw := c.oldw
          let mut oldh := c.oldh
          let mut nx := c.x
          let mut ny := c.y
          let mut nw := c.w
          let mut nh := c.h
          if (mask &&& X11.CWX) != 0 then oldx := c.x; nx := m.mx + x
          if (mask &&& X11.CWY) != 0 then oldy := c.y; ny := m.my + y
          if (mask &&& X11.CWWidth) != 0 then oldw := c.w; nw := Util.maxInt 1 w
          if (mask &&& X11.CWHeight) != 0 then oldh := c.h; nh := Util.maxInt 1 h
          let effBw := c.effectiveBorderWidth
          if (nx + nw) > m.mx + m.mw && c.isfloating then
            nx := m.mx + (m.mw / 2 - Pure.clientWidth nw effBw / 2)
          if (ny + nh) > m.my + m.mh && c.isfloating then
            ny := m.my + (m.mh / 2 - Pure.clientHeight nh effBw / 2)
          modifyClient win fun cl => {
            cl with oldx, oldy, oldw, oldh, x := nx, y := ny, w := nw, h := nh
          }
          if (mask &&& (X11.CWX ||| X11.CWY)) != 0 &&
              (mask &&& (X11.CWWidth ||| X11.CWHeight)) == 0 then
            if let some c1 ← getClient? win then
              configure c1
          if let some c1 ← getClient? win then
            if isClientVisible c1 m then
              X11.moveResizeWindow st.dpy win (Int32.ofInt nx) (Int32.ofInt ny)
                nw.toNat.toUInt32 nh.toNat.toUInt32
        else
          configure c
    else
      X11.configureWindow st.dpy win mask (Int32.ofInt x) (Int32.ofInt y)
        (Int32.ofInt w) (Int32.ofInt h) (Int32.ofInt bw) above detail.toNat.toUInt32
    X11.sync st.dpy false
  | .destroyNotify win =>
    if (← winToClient win).isSome then
      unmanage win true
    else if (← winToSystrayIcon win).isSome then
      removeSystrayIcon win
      if let some stMon ← systrayToMon none then
        drawBar stMon
      updateSystray
  | .enterNotify win mode detail =>
    if (mode != X11.NotifyNormal || detail == X11.NotifyInferior) && win != st.root then return
    let c? ← winToClient win
    let monId ← match c? with | some c => pure c.mon | none => winToMon win
    let selWin := (← getSelMon?).bind (·.sel)
    let switchedMon := monId != st.selmon
    if switchedMon then
      unfocus selWin true
      modify fun s => { s with selmon := monId }
    else if c?.isNone || selWin == some win then
      return
    focus (if c?.isSome then some win else none)
    if switchedMon then
      syncSystrayAfterMonSwitch
  | .expose win count =>
    if count == 0 then
      let monId ← winToMon win
      drawBar monId
      if (← systrayToMon (some monId)) == some monId then
        updateSystray
  | .focusIn win =>
    if let some selWin := (← getSelMon?).bind (·.sel) then
      if win != selWin then
        setFocus selWin
  | .keyPress _ keycode state =>
    let ks ← X11.keycodeToKeysym st.dpy keycode 0
    let cleanState := Pure.cleanMask st.numlockmask state
    for kb in Config.keys do
      if kb.keysym == ks && Pure.cleanMask st.numlockmask kb.mod == cleanState then
        runAction kb.action
  | .mappingNotify win req firstCode count =>
    X11.refreshKeyboardMapping st.dpy win req.toNat.toUInt32 firstCode.toNat.toUInt32 count.toNat.toUInt32
    if req == X11.MappingKeyboard || req == X11.MappingModifier then
      grabKeys
  | .mapRequest win =>
    if let some ic ← winToSystrayIcon win then
      if let some trayWin := st.systrayWin then
        let _ ← sendEvent ic.win st.xatoms.xembed X11.StructureNotifyMask X11.currentTime X11.XEMBED_WINDOW_ACTIVATE 0 trayWin X11.XEMBED_EMBEDDED_VERSION
        if let some stMon ← systrayToMon none then
          drawBar stMon
        updateSystray
      return
    if let some wa ← X11.getWindowAttributes st.dpy win then
      if wa.overrideRedirect then return
      if (← winToClient win).isNone then
        manage win wa
  | .motionNotify win _ _ xr yr _ =>
    if win != st.root then return
    let monId ← rectToMon xr yr 1 1
    if st.lastMotionMon.isSome && st.lastMotionMon != some monId then
      if monId != st.selmon then
        if let some sm ← getSelMon? then
          unfocus sm.sel true
        modify fun s => { s with selmon := monId }
        focus none
        syncSystrayAfterMonSwitch
    modify fun s => { s with lastMotionMon := some monId }
  | .propertyNotify win atom propState =>
    if let some ic ← winToSystrayIcon win then
      if atom == X11.XA_WM_NORMAL_HINTS then
        let ic' ← readSizeHints st.dpy win ic
        modify fun s => { s with systrayIcons := s.systrayIcons.map fun x => if x.win == win then ic' else x }
        updateSystrayIconGeom win ic'.w ic'.h
      else
        updateSystrayIconState win atom
      if let some stMon ← systrayToMon none then
        drawBar stMon
      updateSystray
      return
    if win == st.root && atom == X11.XA_WM_NAME then
      updateStatus
    else if propState == X11.PropertyDelete then
      return
    else if let some c ← winToClient win then
      if atom == X11.XA_WM_TRANSIENT_FOR then
        if !c.isfloating && !c.isfullscreen then
          if let some trans ← X11.getTransientForHint st.dpy win then
            if (← winToClient trans).isSome then
              modifyClient win fun cl => { cl with isfloating := true }
              if let some c' ← getClient? win then
                let (_, nx, ny, nw, nh) ← applySizeHints win c'.x c'.y c'.w c'.h false
                resizeClient win nx ny nw nh
              X11.raiseWindow st.dpy win
              arrange (some c.mon)
      else if atom == X11.XA_WM_NORMAL_HINTS then
        modifyClient win fun cl => { cl with hintsvalid := false }
      else if atom == X11.XA_WM_HINTS then
        updateWMHints win
        drawBars
      if atom == X11.XA_WM_NAME || atom == st.netatoms.wmName then
        updateTitle win
        if let some cm ← getMon? c.mon then
          if cm.sel == some win then
            drawBar c.mon
      if atom == st.netatoms.wmWindowType then
        let wasFloat := c.isfloating
        updateWindowType win
        if let some c' ← getClient? win then
          if !wasFloat && c'.isfloating && !c'.isfullscreen then
            let (_, nx, ny, nw, nh) ← applySizeHints win c'.x c'.y c'.w c'.h false
            resizeClient win nx ny nw nh
            X11.raiseWindow st.dpy win
            arrange (some c'.mon)
  | .resizeRequest win w h =>
    if (← winToSystrayIcon win).isSome then
      updateSystrayIconGeom win w h
      if let some stMon ← systrayToMon none then
        drawBar stMon
      updateSystray
  | .unmapNotify win sendEv =>
    if (← winToClient win).isSome then
      if sendEv then
        setClientState win X11.WithdrawnState
      else
        unmanage win false
    else if let some ic ← winToSystrayIcon win then
      if ic.tags != 0 then
        X11.mapRaised st.dpy win
        updateSystray
  | .buttonRelease .. => pure ()
  | .other _ _ => pure ()

end

def scan : DwmM Unit := do
  let st ← get
  let wins ← X11.queryTree st.dpy st.root
  for w in wins do
    if let some wa ← X11.getWindowAttributes st.dpy w then
      if !wa.overrideRedirect && (← X11.getTransientForHint st.dpy w).isNone then
        let state ← X11.getState st.dpy w st.wmatoms.state
        if wa.mapState == X11.IsViewable || state == X11.IconicState then
          manage w wa
  for w in wins do
    if let some wa ← X11.getWindowAttributes st.dpy w then
      if !wa.overrideRedirect && (← winToClient w).isNone && (← X11.getTransientForHint st.dpy w).isSome then
        let state ← X11.getState st.dpy w st.wmatoms.state
        if wa.mapState == X11.IsViewable || state == X11.IconicState then
          manage w wa

def runAutostart (dpy : X11.Display) : IO Unit := do
  let some home ← IO.getEnv "HOME" | return
  let xdg? ← IO.getEnv "XDG_DATA_HOME"
  let mut pathPfx :=
    match xdg? with
    | some x => if !x.isEmpty then s!"{x}/dwm" else s!"{home}/.local/share/dwm"
    | none => s!"{home}/.local/share/dwm"
  if !(← System.FilePath.isDir ⟨pathPfx⟩) then
    pathPfx := s!"{home}/.dwm"
  let blockPath := s!"{pathPfx}/autostart_blocking"
  if ← X11.isExecutable blockPath then
    let _ ← X11.spawnWait dpy #[blockPath]
  let asyncPath := s!"{pathPfx}/autostart"
  if ← X11.isExecutable asyncPath then
    X11.spawn dpy #[asyncPath]

def cleanup : DwmM Unit := do
  runAction (.view 0xFFFFFFFF)
  let st ← get
  for mid in [0:st.mons.size] do
    modifyMon mid fun m => (m.setCurTagset Config.tagMask).setCurLayout .floating
  arrange none
  for mid in [0:(← get).mons.size] do
    if let some m ← getMon? mid then
      for sw in m.stack do
        unmanage sw false
  X11.ungrabKey st.dpy X11.anyKey X11.anyModifier st.root
  for m in (← get).mons do
    if m.barwin != X11.noneWin then
      X11.unmapWindow st.dpy m.barwin
      X11.destroyWindow st.dpy m.barwin
  if Config.showsystray then
    if let some tw := (← get).systrayWin then
      X11.unmapWindow st.dpy tw
      X11.destroyWindow st.dpy tw
  Drw.curFree st.drw st.cursors.normal
  Drw.curFree st.drw st.cursors.resize
  Drw.curFree st.drw st.cursors.move
  Drw.scmFree st.drw st.schemes.norm
  Drw.scmFree st.drw st.schemes.sel
  X11.destroyWindow st.dpy st.wmcheckwin
  Drw.free st.drw
  X11.sync st.dpy false
  X11.setInputFocus st.dpy X11.pointerRoot
  X11.deleteProperty st.dpy st.root st.netatoms.activeWindow

def runLoop : DwmM Unit := do
  let dpy := (← get).dpy
  X11.sync dpy false
  while (← get).running do
    match ← X11.nextEvent dpy with
    | none => break
    | some ev => handleEvent ev

def dwmMain (args : List String) : IO UInt32 := do
  match args with
  | ["-v"] => Util.die s!"dwm-{Util.version}"
  | [] => pure ()
  | _ => Util.die "usage: dwm [-v]"

  let locOk ← X11.setLocaleCtype
  let xSup ← X11.supportsLocale
  if !locOk || !xSup then
    IO.eprintln "warning: no locale support"

  let some dpy ← X11.openDisplay ""
    | Util.die "dwm: cannot open display"

  X11.setErrorHandlerMode 0
  let screen ← X11.defaultScreen dpy
  let root ← X11.rootWindow dpy screen
  X11.selectInput dpy root X11.SubstructureRedirectMask
  X11.sync dpy false
  X11.setErrorHandlerMode 1
  X11.sync dpy false

  X11.setupSigchld

  let sw := Util.maxInt 1 (← X11.displayWidth dpy screen).toInt
  let sh := Util.maxInt 1 (← X11.displayHeight dpy screen).toInt
  let drw ← Drw.create dpy screen root sw sh
  let fonts ← Drw.fontsetCreate drw Config.fonts
  let some firstFont := fonts[0]?
    | Util.die "no fonts could be loaded."
  let lrpad := firstFont.h
  let bh := firstFont.h + 2

  let utf8string ← X11.internAtom dpy "UTF8_STRING"
  let wmatoms : WMAtoms := {
    protocols := ← X11.internAtom dpy "WM_PROTOCOLS"
    delete := ← X11.internAtom dpy "WM_DELETE_WINDOW"
    state := ← X11.internAtom dpy "WM_STATE"
    takeFocus := ← X11.internAtom dpy "WM_TAKE_FOCUS"
  }
  let netatoms : NetAtoms := {
    supported := ← X11.internAtom dpy "_NET_SUPPORTED"
    wmName := ← X11.internAtom dpy "_NET_WM_NAME"
    wmState := ← X11.internAtom dpy "_NET_WM_STATE"
    wmCheck := ← X11.internAtom dpy "_NET_SUPPORTING_WM_CHECK"
    systemTray := ← X11.internAtom dpy s!"_NET_SYSTEM_TRAY_S{screen}"
    systemTrayOP := ← X11.internAtom dpy "_NET_SYSTEM_TRAY_OPCODE"
    systemTrayOrientation := ← X11.internAtom dpy "_NET_SYSTEM_TRAY_ORIENTATION"
    systemTrayOrientationHorz := ← X11.internAtom dpy "_NET_SYSTEM_TRAY_ORIENTATION_HORZ"
    wmFullscreen := ← X11.internAtom dpy "_NET_WM_STATE_FULLSCREEN"
    activeWindow := ← X11.internAtom dpy "_NET_ACTIVE_WINDOW"
    wmWindowType := ← X11.internAtom dpy "_NET_WM_WINDOW_TYPE"
    wmWindowTypeDialog := ← X11.internAtom dpy "_NET_WM_WINDOW_TYPE_DIALOG"
    clientList := ← X11.internAtom dpy "_NET_CLIENT_LIST"
  }
  let xatoms : XAtoms := {
    manager := ← X11.internAtom dpy "MANAGER"
    xembed := ← X11.internAtom dpy "_XEMBED"
    xembedInfo := ← X11.internAtom dpy "_XEMBED_INFO"
  }

  let cursors : Cursors := {
    normal := ← Drw.curCreate drw X11.XC_left_ptr
    resize := ← Drw.curCreate drw X11.XC_sizing
    move := ← Drw.curCreate drw X11.XC_fleur
  }
  let (nfg, nbg, nbd) := Config.normColors
  let (sfg, sbg, sbd) := Config.selColors
  let schemes : Schemes := {
    norm := ← Drw.scmCreate drw nfg nbg nbd
    sel := ← Drw.scmCreate drw sfg sbg sbd
  }

  let wmcheckwin ← X11.createSimpleWindow dpy root 0 0 1 1 0 0 0
  X11.changePropWindow dpy wmcheckwin netatoms.wmCheck false wmcheckwin
  X11.changePropString dpy wmcheckwin netatoms.wmName utf8string "dwm"
  X11.changePropWindow dpy root netatoms.wmCheck false wmcheckwin

  let supportedAtoms : Array X11.Atom := #[
    netatoms.supported, netatoms.wmName, netatoms.wmState, netatoms.wmCheck,
    netatoms.systemTray, netatoms.systemTrayOP, netatoms.systemTrayOrientation,
    netatoms.systemTrayOrientationHorz, netatoms.wmFullscreen, netatoms.activeWindow,
    netatoms.wmWindowType, netatoms.wmWindowTypeDialog, netatoms.clientList
  ]
  X11.changePropAtoms dpy root netatoms.supported false supportedAtoms
  X11.deleteProperty dpy root netatoms.clientList

  let rootMask :=
    X11.SubstructureRedirectMask ||| X11.SubstructureNotifyMask |||
    X11.ButtonPressMask ||| X11.PointerMotionMask ||| X11.EnterWindowMask |||
    X11.LeaveWindowMask ||| X11.StructureNotifyMask ||| X11.PropertyChangeMask
  X11.changeWindowRootAttrs dpy root rootMask cursors.normal
  X11.selectInput dpy root rootMask

  let initState : WMState := {
    dpy, screen, root, wmcheckwin
    sw, sh, bh, lrpad
    running := true
    numlockmask := 0
    stext := s!"dwm-{Util.version}"
    drw
    cursors
    schemes
    wmatoms, netatoms, xatoms
    mons := #[createMon 0 0]
    selmon := 0
    clients := {}
    systrayWin := none
    systrayIcons := []
    lastMotionMon := none
    lastLayout := .tile
  }

  let (_, _) ← (do
    let _ ← updateGeom
    updateSystray
    updateBars
    updateStatus
    grabKeys
    focus none
    scan
    runAutostart dpy
    runLoop
    cleanup
  ).run initState

  X11.closeDisplay dpy
  return 0

end Dwm
