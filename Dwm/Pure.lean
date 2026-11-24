import X11
import Dwm.Types
import Dwm.Config
import Dwm.Util

namespace Dwm.Pure

def cleanMask (numlockmask mask : UInt32) : UInt32 :=
  let validMods :=
    X11.ShiftMask ||| X11.ControlMask ||| X11.Mod1Mask |||
    X11.Mod2Mask ||| X11.Mod3Mask ||| X11.Mod4Mask ||| X11.Mod5Mask
  mask &&& (~~~(numlockmask ||| X11.LockMask)) &&& validMods

def intersect (x y w h mx my mw mh : Int) : Int :=
  let dx := Util.maxInt 0 (Util.minInt (x + w) (mx + mw) - Util.maxInt x mx)
  let dy := Util.maxInt 0 (Util.minInt (y + h) (my + mh) - Util.maxInt y my)
  dx * dy

def clientWidth (w bw : Int) : Int := w + 2 * bw
def clientHeight (h bw : Int) : Int := h + 2 * bw

def isVisible (clientTags monTagset : UInt32) (isSticky : Bool) : Bool :=
  (clientTags &&& monTagset) != 0 || isSticky

def uniqueRects (rects : Array X11.RawRect) : Array X11.RawRect :=
  rects.foldl (init := #[]) fun acc r =>
    if acc.contains r then acc else acc.push r

def computeNumlockMask (nlKeycode : UInt8) (maxKeyPerMod : Nat) (modmap : Array UInt8) : UInt32 :=
  if nlKeycode == 0 || maxKeyPerMod == 0 then 0
  else Id.run do
    let mut mask : UInt32 := 0
    for i in [0:8] do
      for j in [0:maxKeyPerMod] do
        if modmap.getD (i * maxKeyPerMod + j) 0 == nlKeycode then
          mask := (1 : UInt32) <<< i.toUInt32
    return mask

private def applySizeHintsRaw
    (c : Client) (mon : Monitor) (sw sh bh : Int) (resizehints : Bool)
    (layoutHasArrange : Bool) (x y w h : Int) (interact : Bool) :
    Int × Int × Int × Int := Id.run do
  let mut x := x
  let mut y := y
  let mut w := Util.maxInt 1 w
  let mut h := Util.maxInt 1 h
  let bw := c.effectiveBorderWidth
  let cw := clientWidth c.w bw
  let ch := clientHeight c.h bw
  if interact then
    if x > sw then x := sw - cw
    if y > sh then y := sh - ch
    if x + w + 2 * bw < 0 then x := 0
    if y + h + 2 * bw < 0 then y := 0
  else
    if x >= mon.wx + mon.ww then x := mon.wx + mon.ww - cw
    if y >= mon.wy + mon.wh then y := mon.wy + mon.wh - ch
    if x + w + 2 * bw <= mon.wx then x := mon.wx
    if y + h + 2 * bw <= mon.wy then y := mon.wy
  if h < bh then h := bh
  if w < bh then w := bh
  if resizehints || c.isfloating || !layoutHasArrange then
    let baseismin := c.basew == c.minw && c.baseh == c.minh
    if !baseismin then
      w := w - c.basew
      h := h - c.baseh
    if c.mina > 0.0 && c.maxa > 0.0 then
      let wf := Float.ofInt w
      let hf := Float.ofInt h
      if hf > 0.0 && c.maxa < wf / hf then
        w := Util.floatToNonnegInt (hf * c.maxa + 0.5)
      else if wf > 0.0 && c.mina < hf / wf then
        h := Util.floatToNonnegInt (wf * c.mina + 0.5)
    if baseismin then
      w := w - c.basew
      h := h - c.baseh
    if c.incw > 0 then
      w := w - Int.tmod w c.incw
    if c.inch > 0 then
      h := h - Int.tmod h c.inch
    w := Util.maxInt (w + c.basew) c.minw
    h := Util.maxInt (h + c.baseh) c.minh
    if c.maxw > 0 then w := Util.minInt w c.maxw
    if c.maxh > 0 then h := Util.minInt h c.maxh
  return (x, y, w, h)

def applySizeHintsPure
    (c : Client) (mon : Monitor) (sw sh bh : Int) (resizehints : Bool)
    (layoutHasArrange : Bool) (x y w h : Int) (interact : Bool) :
    Bool × Int × Int × Int × Int :=
  let (x, y, w0, h0) := applySizeHintsRaw c mon sw sh bh resizehints layoutHasArrange x y w h interact
  let w := Util.maxInt 1 w0
  let h := Util.maxInt 1 h0
  let changed := x != c.x || y != c.y || w != c.w || h != c.h
  (changed, x, y, w, h)

def computeTileGeoms (wx wy ww wh nmaster : Int) (mfact : Float)
    (bws : Array Int) : Array (Int × Int × Int × Int) := Id.run do
  let n := Int.ofNat bws.size
  if n == 0 then return #[]
  let mw : Int :=
    if n > nmaster then
      if nmaster > 0 then Util.floatToNonnegInt (Float.ofInt ww * mfact) else 0
    else ww
  let mut my : Int := 0
  let mut ty : Int := 0
  let mut out : Array (Int × Int × Int × Int) := Array.mkEmpty bws.size
  for idx in [0:bws.size] do
    let i := Int.ofNat idx
    let bw := bws.getD idx 0
    if i < nmaster then
      let denom := Util.minInt n nmaster - i
      let h := (wh - my) / (if denom > 0 then denom else 1)
      let rw := mw - 2 * bw
      let rh := h - 2 * bw
      out := out.push (wx, wy + my, rw, rh)
      if my + rh + 2 * bw < wh then
        my := my + rh + 2 * bw
    else
      let denom := n - i
      let h := (wh - ty) / (if denom > 0 then denom else 1)
      let rw := ww - mw - 2 * bw
      let rh := h - 2 * bw
      out := out.push (wx + mw, wy + ty, rw, rh)
      if ty + rh + 2 * bw < wh then
        ty := ty + rh + 2 * bw
  return out

def computeNoBorder (isSingleTiled : Bool) (layoutKind : LayoutKind)
    (isFullscreen isFloating : Bool) (w h bw : Int) : Int × Int × Int :=
  if (isSingleTiled || layoutKind == .monocle) &&
     !isFullscreen && !isFloating && layoutKind != .floating then
    (w + bw * 2, h + bw * 2, 0)
  else
    (w, h, bw)

def computeMonocleLabel (tiledWins : List X11.Window) (topStack : Option X11.Window) : String := Id.run do
  let mut a : Nat := 0
  let mut s : Nat := 0
  for w in tiledWins do
    if topStack == some w then
      s := a + 1
    a := a + 1
  if s == 0 && a > 0 then
    s := 1
  return s!"[M] [{s}/{a}]"

def scalePolygon (x y ow oh sw sh : Int) (filled : Bool)
    (pts : Array (Int × Int)) : Array (Int × Int) :=
  let sw' := if filled then sw else sw - 1
  let sh' := if filled then sh else sh - 1
  let ow' := if ow == 0 then 1 else ow
  let oh' := if oh == 0 then 1 else oh
  pts.map fun (px, py) => (px * sw' / ow' + x, py * sh' / oh' + y)

private def strContains (haystack needle : String) : Bool :=
  if needle.isEmpty then true else (haystack.splitOn needle).length > 1

structure RuleMatchResult where
  tags : UInt32
  hasRuleTags : Bool
  isFloating : Bool
  floatX : Option Int
  floatY : Option Int
  floatW : Option Int
  floatH : Option Int
  floatBorderPx : Option Int
  targetMonNum : Option Int
  deriving Repr

def applyRulesPure (rules : Array Rule) (cls inst title : String)
    (monTagset : UInt32) (tagMask spTagMask : UInt32) : RuleMatchResult := Id.run do
  let mut isFloating := false
  let mut tags : UInt32 := 0
  let mut floatX : Option Int := none
  let mut floatY : Option Int := none
  let mut floatW : Option Int := none
  let mut floatH : Option Int := none
  let mut floatBorderPx : Option Int := none
  let mut targetMonNum : Option Int := none
  for r in rules do
    let mTitle := match r.title with | none => true | some t => strContains title t
    let mCls := match r.cls with | none => true | some c => strContains cls c
    let mInst := match r.instanceName with | none => true | some i => strContains inst i
    if mTitle && mCls && mInst then
      isFloating := r.isFloating
      tags := tags ||| r.tags
      if r.floatBorderPx >= 0 then
        floatBorderPx := some r.floatBorderPx
      if r.isFloating then
        if r.floatX >= 0 then floatX := some r.floatX
        if r.floatY >= 0 then floatY := some r.floatY
        if r.floatW >= 0 then floatW := some r.floatW
        if r.floatH >= 0 then floatH := some r.floatH
      if r.monitor >= 0 then
        targetMonNum := some r.monitor
  let hasRuleTags := (tags &&& tagMask) != 0
  let finalTags :=
    if hasRuleTags then tags &&& tagMask
    else monTagset &&& (~~~spTagMask)
  return {
    tags := finalTags
    hasRuleTags
    isFloating
    floatX
    floatY
    floatW
    floatH
    floatBorderPx
    targetMonNum
  }

def selectFocusStack (visibleClients : List X11.Window) (sel : X11.Window)
    (delta : Int) : Option X11.Window :=
  if delta > 0 then
    match visibleClients.dropWhile (· != sel) with
    | _ :: next :: _ => some next
    | _ => visibleClients.head?
  else
    let before := visibleClients.takeWhile (· != sel)
    match before.getLast? with
    | some prev => some prev
    | none => visibleClients.getLast?

def dirToMonIdx (count curIdx : Nat) (dir : Int) : Nat :=
  if count == 0 then 0
  else if dir > 0 then
    if curIdx + 1 < count then curIdx + 1 else 0
  else
    if curIdx == 0 || curIdx >= count then count - 1 else curIdx - 1

def rectToMonIdx (mons : Array (Int × Int × Int × Int)) (fallback : Nat)
    (x y w h : Int) : Nat := Id.run do
  let mut best := fallback
  let mut maxArea : Int := 0
  for hIdx : idx in [0:mons.size] do
    let (mx, my, mw, mh) := mons[idx]
    let a := intersect x y w h mx my mw mh
    if a > maxArea then
      maxArea := a
      best := idx
  return best

def systrayToMonIdx (count selIdx : Nat) (pinning : Nat)
    (failFirst : Bool) : Nat :=
  if count == 0 then 0
  else if pinning == 0 then selIdx
  else if failFirst && count < pinning then 0
  else if pinning <= count then pinning - 1
  else count - 1

def computeSystrayWidth (iconWidths : List Int) (spacing : Int)
    (showsystray : Bool) : Int :=
  if !showsystray then 1
  else
    let w := iconWidths.foldl (fun acc iw => acc + iw + spacing) 0
    if w != 0 then w + spacing else 1

private def firstSetBit (mask : UInt32) (n : Nat) : Nat :=
  let rec go (i : Nat) : Nat :=
    if i < n then
      if (mask &&& ((1 : UInt32) <<< i.toUInt32)) != 0 then i
      else go (i + 1)
    else n
  go 0

def pertagOnView (p : Pertag) (rawArg maskedTagset : UInt32) (numRegularTags : Nat) : Pertag :=
  if maskedTagset != 0 then
    let prev := p.curTag
    let cur :=
      if rawArg == 0xFFFFFFFF then 0
      else
        let i := firstSetBit rawArg numRegularTags
        if i < numRegularTags then i + 1 else 0
    { p with curTag := cur, prevTag := prev }
  else
    { p with curTag := p.prevTag, prevTag := p.curTag }

def pertagOnToggleView (p : Pertag) (newTagset : UInt32) (numRegularTags : Nat) : Pertag :=
  let allRegularMask : UInt32 :=
    if numRegularTags == 0 then 0
    else if numRegularTags < 32 then ((1 : UInt32) <<< numRegularTags.toUInt32) - 1
    else 0xFFFFFFFF
  if newTagset == 0xFFFFFFFF || (numRegularTags > 0 && (newTagset &&& allRegularMask) == allRegularMask) then
    { p with prevTag := p.curTag, curTag := 0 }
  else if p.curTag == 0 || (newTagset &&& ((1 : UInt32) <<< (p.curTag - 1).toUInt32)) == 0 then
    let i := firstSetBit newTagset numRegularTags
    let cur := if i < numRegularTags then i + 1 else 0
    { p with prevTag := p.curTag, curTag := cur }
  else
    p

def shouldThrottleMotion (lastTime curTime refreshrate : UInt64) : Bool :=
  lastTime != 0 && refreshrate > 0 &&
    (curTime.toUInt32 - lastTime.toUInt32).toUInt64 <= (1000 / refreshrate)

end Dwm.Pure
