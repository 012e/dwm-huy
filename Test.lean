import X11
import Dwm

open Dwm

private def assertEq [BEq α] [Repr α] (name : String) (actual expected : α) : IO Unit := do
  if actual != expected then
    throw <| IO.userError s!"FAIL {name}: got {repr actual}, expected {repr expected}"

private def assertTrue (name : String) (cond : Bool) : IO Unit := do
  if !cond then
    throw <| IO.userError s!"FAIL {name}: expected true"

def main : IO UInt32 := do
  -- 1. Util & UTF-8 decoding
  assertEq "maxInt" (Util.maxInt 3 7) 7
  assertEq "minInt" (Util.minInt 3 7) 3
  assertTrue "betweenInt true" (Util.betweenInt 5 1 10)
  assertTrue "betweenInt false" (!Util.betweenInt 11 1 10)

  let ascii := "A".toUTF8
  assertEq "utf8 ASCII" (Util.utf8Decode ascii 0) (0x41, 1, false)
  let twoByte := "é".toUTF8
  assertEq "utf8 2-byte" (Util.utf8Decode twoByte 0) (0xE9, 2, false)
  let threeByte := "€".toUTF8
  assertEq "utf8 3-byte" (Util.utf8Decode threeByte 0) (0x20AC, 3, false)
  let fourByte := "😀".toUTF8
  assertEq "utf8 4-byte" (Util.utf8Decode fourByte 0) (0x1F600, 4, false)
  let overlong := ByteArray.mk #[0xC0, 0xAF]
  assertEq "utf8 overlong" (Util.utf8Decode overlong 0) (Util.utfInvalid, 2, true)
  let badCont := ByteArray.mk #[0xE2, 0x28, 0xA1]
  assertEq "utf8 bad continuation" (Util.utf8Decode badCont 0) (Util.utfInvalid, 1, true)
  let badLead := ByteArray.mk #[0x80]
  assertEq "utf8 bad lead" (Util.utf8Decode badLead 0) (Util.utfInvalid, 1, true)

  -- 2. Config parity
  assertEq "tags.size" Config.tags.size 10
  assertEq "scratchpads.size" Config.scratchpads.size 3
  assertEq "numTags" Config.numTags 13
  assertEq "tagMask" Config.tagMask (((1 : UInt32) <<< 13) - 1)
  assertEq "spTag 0" (Config.spTag 0) ((1 : UInt32) <<< 10)
  assertEq "spTag 1" (Config.spTag 1) ((1 : UInt32) <<< 11)
  assertEq "spTag 2" (Config.spTag 2) ((1 : UInt32) <<< 12)
  assertEq "spTagMask" Config.spTagMask ((0x7 : UInt32) <<< 10)
  assertEq "floatx 0.5" (Config.floatx 0.5) 480
  assertEq "floaty 0.5" (Config.floaty 0.5) 270
  assertEq "floatw 0.5" (Config.floatw 0.5) 960
  assertEq "floath 0.5" (Config.floath 0.5) 540
  assertEq "taglayouts[0]" (Config.taglayouts.getD 0 .tile) .monocle
  assertEq "taglayouts[1]" (Config.taglayouts.getD 1 .monocle) .tile

  -- 3. Pure WM logic (uniqueRects & computeNumlockMask moved out of C)
  let nl := X11.Mod2Mask
  assertEq "cleanMask strips lock+numlock"
    (Pure.cleanMask nl (X11.Mod4Mask ||| X11.LockMask ||| nl)) X11.Mod4Mask
  assertEq "intersect" (Pure.intersect 0 0 100 100 50 50 100 100) 2500
  assertEq "intersect disjoint" (Pure.intersect 0 0 10 10 20 20 10 10) 0

  let rects : Array X11.RawRect := #[
    { x := 0, y := 0, w := 1920, h := 1080 },
    { x := 0, y := 0, w := 1920, h := 1080 },
    { x := 1920, y := 0, w := 1920, h := 1080 }
  ]
  assertEq "uniqueRects" (Pure.uniqueRects rects).size 2
  assertEq "computeNumlockMask missing" (Pure.computeNumlockMask 0 2 #[0, 0, 0, 0]) 0
  assertEq "computeNumlockMask Mod2" (Pure.computeNumlockMask 77 1 #[0, 0, 0, 0, 77, 0, 0, 0]) X11.Mod2Mask

  -- 4. Tile geometry
  let geoms := Pure.computeTileGeoms 0 20 1920 1060 1 0.55 #[1, 1, 1]
  assertEq "tile count" geoms.size 3
  assertEq "tile master" (geoms.getD 0 (0, 0, 0, 0)) (0, 20, 1054, 1058)
  assertEq "tile stack 1" (geoms.getD 1 (0, 0, 0, 0)) (1056, 20, 862, 528)
  assertEq "tile stack 2" (geoms.getD 2 (0, 0, 0, 0)) (1056, 550, 862, 528)

  -- 5. Noborder
  assertEq "noborder single tiled"
    (Pure.computeNoBorder true .tile false false 100 100 1) (102, 102, 0)
  assertEq "noborder multi tiled"
    (Pure.computeNoBorder false .tile false false 100 100 1) (100, 100, 1)
  assertEq "noborder monocle"
    (Pure.computeNoBorder false .monocle false false 100 100 1) (102, 102, 0)
  assertEq "noborder floating"
    (Pure.computeNoBorder true .tile false true 100 100 1) (100, 100, 1)

  -- 6. Monocle label & polygon scaling
  assertEq "monocle label" (Pure.computeMonocleLabel [10, 20, 30] (some 20)) "[M] [2/3]"
  assertEq "monocle label fallback" (Pure.computeMonocleLabel [10, 20] (some 99)) "[M] [1/2]"
  let scaled := Pure.scalePolygon 10 20 4 8 8 16 true Config.stickyicon
  assertEq "scalePolygon[0]" (scaled.getD 0 (0, 0)) (10, 20)
  assertEq "scalePolygon[2]" (scaled.getD 2 (0, 0)) (18, 36)

  -- 7. Rules matching
  let rFirefox := Pure.applyRulesPure Config.rules "firefox" "Navigator" "Mozilla" 2 Config.tagMask Config.spTagMask
  assertEq "firefox tags" rFirefox.tags 1
  assertEq "firefox floating" rFirefox.isFloating false
  let rFloaty := Pure.applyRulesPure Config.rules "ghostty" "floatyghostty" "tmux" 1 Config.tagMask Config.spTagMask
  assertEq "floaty tags" rFloaty.tags (Config.spTag 1)
  assertEq "floaty floating" rFloaty.isFloating true
  assertEq "floaty geom" (rFloaty.floatX, rFloaty.floatY, rFloaty.floatW, rFloaty.floatH)
    (some 192, some 108, some 1536, some 864)
  let rDefault := Pure.applyRulesPure Config.rules "unknown" "unknown" "title" (4 ||| Config.spTag 0) Config.tagMask Config.spTagMask
  assertEq "default strips spTagMask" rDefault.tags 4

  -- 8. Focus stack & monitors & systray
  assertEq "focusStack +1" (Pure.selectFocusStack [1, 2, 3] 2 1) (some 3)
  assertEq "focusStack +1 wrap" (Pure.selectFocusStack [1, 2, 3] 3 1) (some 1)
  assertEq "focusStack -1" (Pure.selectFocusStack [1, 2, 3] 2 (-1)) (some 1)
  assertEq "focusStack -1 wrap" (Pure.selectFocusStack [1, 2, 3] 1 (-1)) (some 3)
  assertEq "dirToMon +1 wrap" (Pure.dirToMonIdx 2 1 1) 0
  assertEq "dirToMon -1 wrap" (Pure.dirToMonIdx 2 0 (-1)) 1
  assertEq "rectToMon" (Pure.rectToMonIdx #[(0, 0, 1920, 1080), (1920, 0, 1920, 1080)] 0 2000 100 100 100) 1
  assertEq "systrayWidth empty" (Pure.computeSystrayWidth [] 2 true) 1
  assertEq "systrayWidth 2 icons" (Pure.computeSystrayWidth [20, 20] 2 true) 46

  -- 9. Pertag & bounds safety
  let pt0 := (createMon 0 0).pertag
  let pt1 := Pure.pertagOnView pt0 ((1 : UInt32) <<< 2) ((1 : UInt32) <<< 2) 10
  assertEq "pertagOnView curTag" pt1.curTag 3
  assertEq "pertagOnView prevTag" pt1.prevTag 1
  let pt2 := Pure.pertagOnView pt1 0 0 10
  assertEq "pertagOnView toggle back" pt2.curTag 1
  let ptSp := Pure.pertagOnView pt0 (Config.spTag 0) (Config.spTag 0) 10
  assertTrue "pertagOnView scratchpad in bounds" (ptSp.curTag ≤ 10)
  let ptAll := Pure.pertagOnView pt0 0xFFFFFFFF Config.tagMask 10
  assertEq "pertagOnView all tags" ptAll.curTag 0

  -- 10. Sign-extension & edge-case tests
  assertEq "u64ToInt32 -1" (X11.u64ToInt32 0xFFFFFFFFFFFFFFFF) (-1)
  assertEq "u64ToInt32 -5" (X11.u64ToInt32 0xFFFFFFFFFFFFFFFB) (-5)
  assertEq "u64ToInt32 42" (X11.u64ToInt32 42) 42

  let incClient : Client := {
    win := 1, x := 0, y := 20, w := 500, h := 500, bw := 1,
    basew := 4, baseh := 4, incw := 10, inch := 20, minw := 14, minh := 24
  }
  let testMon := { createMon 0 0 with wx := 0, wy := 20, ww := 1920, wh := 1060 }
  let (_, _, _, cw, ch) := Pure.applySizeHintsPure incClient testMon 1920 1080 20 true true 0 20 503 503 false
  assertEq "applySizeHints incw" cw 494
  assertEq "applySizeHints inch" ch 484

  -- Verify empty needle matches in rules
  let emptyNeedleRule : Rule := {
    cls := some "", instanceName := none, title := none,
    tags := 4, isFloating := true, monitor := -1,
    floatX := -1, floatY := -1, floatW := -1, floatH := -1, floatBorderPx := -1
  }
  let rEmpty := Pure.applyRulesPure #[emptyNeedleRule] "AnyClass" "inst" "title" 1 Config.tagMask Config.spTagMask
  assertEq "empty needle rule tags" rEmpty.tags 4
  assertEq "empty needle rule floating" rEmpty.isFloating true

  -- Verify Config.buttons has no duplicate (click, mask, button) entries
  let mut seenBtns : Array (ClickTarget × UInt32 × UInt32) := #[]
  for b in Config.buttons do
    let key := (b.click, b.mask, b.button)
    assertTrue s!"no duplicate button {repr b.click} {b.mask} {b.button}" (!seenBtns.contains key)
    seenBtns := seenBtns.push key

  -- Verify createMon initializes tag 0 to monocle and alternate to floating
  let m0 := createMon 0 0
  assertEq "createMon lt0" m0.lt0 .monocle
  assertEq "createMon lt1" m0.lt1 .floating

  IO.println "All dwm-lean tests passed!"
  return 0
