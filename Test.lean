import X11
import Dwm

open Dwm

private def assertEq [BEq α] [Repr α] (name : String) (actual expected : α) : IO Unit := do
  if actual != expected then
    throw <| IO.userError s!"FAIL {name}: got {repr actual}, expected {repr expected}"

private def assertTrue (name : String) (cond : Bool) : IO Unit := do
  if !cond then
    throw <| IO.userError s!"FAIL {name}: expected true"

private def testUtf8 : IO Unit := do
  -- Valid boundary codepoints: 1, 2, 3, 4 bytes
  let validCases : Array (String × ByteArray × UInt32 × Nat) := #[
    ("NUL", ByteArray.mk #[0x00], 0x00, 1),
    ("ASCII A", "A".toUTF8, 0x41, 1),
    ("ASCII max", ByteArray.mk #[0x7F], 0x7F, 1),
    ("2-byte min", ByteArray.mk #[0xC2, 0x80], 0x80, 2),
    ("2-byte é", "é".toUTF8, 0xE9, 2),
    ("2-byte max", ByteArray.mk #[0xDF, 0xBF], 0x7FF, 2),
    ("3-byte min", ByteArray.mk #[0xE0, 0xA0, 0x80], 0x800, 3),
    ("3-byte €", "€".toUTF8, 0x20AC, 3),
    ("3-byte pre-surrogate", ByteArray.mk #[0xED, 0x9F, 0xBF], 0xD7FF, 3),
    ("3-byte post-surrogate", ByteArray.mk #[0xEE, 0x80, 0x80], 0xE000, 3),
    ("3-byte max", ByteArray.mk #[0xEF, 0xBF, 0xBF], 0xFFFF, 3),
    ("4-byte min", ByteArray.mk #[0xF0, 0x90, 0x80, 0x80], 0x10000, 4),
    ("4-byte 😀", "😀".toUTF8, 0x1F600, 4),
    ("4-byte max", ByteArray.mk #[0xF4, 0x8F, 0xBF, 0xBF], 0x10FFFF, 4)
  ]
  for (label, bytes, cp, len) in validCases do
    assertEq s!"utf8 valid {label}" (Util.utf8Decode bytes 0) (cp, len, false)

  -- Invalid sequences: overlong, surrogates, > U+10FFFF, truncated, bad continuations, bad leads
  let invalidCases : Array (String × ByteArray × Nat) := #[
    ("overlong 2-byte NUL", ByteArray.mk #[0xC0, 0x80], 2),
    ("overlong 2-byte /", ByteArray.mk #[0xC0, 0xAF], 2),
    ("overlong 2-byte 7F", ByteArray.mk #[0xC1, 0xBF], 2),
    ("overlong 3-byte", ByteArray.mk #[0xE0, 0x9F, 0xBF], 3),
    ("overlong 4-byte", ByteArray.mk #[0xF0, 0x8F, 0xBF, 0xBF], 4),
    ("surrogate D800", ByteArray.mk #[0xED, 0xA0, 0x80], 3),
    ("surrogate DFFF", ByteArray.mk #[0xED, 0xBF, 0xBF], 3),
    ("above 10FFFF", ByteArray.mk #[0xF4, 0x90, 0x80, 0x80], 4),
    ("bad lead 0x80", ByteArray.mk #[0x80], 1),
    ("bad lead 0xBF", ByteArray.mk #[0xBF], 1),
    ("bad lead 0xF8", ByteArray.mk #[0xF8, 0x80, 0x80, 0x80], 1),
    ("bad lead 0xFE", ByteArray.mk #[0xFE], 1),
    ("bad lead 0xFF", ByteArray.mk #[0xFF], 1),
    ("truncated 2-byte", ByteArray.mk #[0xC2], 1),
    ("truncated 3-byte len 1", ByteArray.mk #[0xE2], 1),
    ("truncated 3-byte len 2", ByteArray.mk #[0xE2, 0x82], 2),
    ("truncated 4-byte len 3", ByteArray.mk #[0xF0, 0x9F, 0x98], 3),
    ("bad cont 2-byte", ByteArray.mk #[0xC2, 0x41], 1),
    ("bad cont 3-byte #1", ByteArray.mk #[0xE2, 0x28, 0xA1], 1),
    ("bad cont 3-byte #2", ByteArray.mk #[0xE2, 0x82, 0x41], 2),
    ("bad cont 4-byte #3", ByteArray.mk #[0xF0, 0x9F, 0x98, 0x20], 3)
  ]
  for (label, bytes, expectedConsumed) in invalidCases do
    assertEq s!"utf8 invalid {label}" (Util.utf8Decode bytes 0) (Util.utfInvalid, expectedConsumed, true)

  -- Out-of-bounds offset
  assertEq "utf8 empty" (Util.utf8Decode ByteArray.empty 0) (Util.utfInvalid, 0, true)
  assertEq "utf8 oob" (Util.utf8Decode "hi".toUTF8 2) (Util.utfInvalid, 0, true)

  -- Full multi-character stream walk with mixed valid/invalid bytes guarantees termination
  let mixed := ByteArray.mk #[0x41, 0xFF, 0xC3, 0xA9, 0xE2, 0x28, 0xF0, 0x9F, 0x98, 0x80, 0xC2]
  let mut pos : Nat := 0
  let mut decoded : Array (UInt32 × Bool) := #[]
  while pos < mixed.size do
    let (cp, step, isErr) := Util.utf8Decode mixed pos
    assertTrue "utf8 stream progress" (step >= 1)
    decoded := decoded.push (cp, isErr)
    pos := pos + step
  assertEq "utf8 stream count" decoded.size 7
  assertEq "utf8 stream[0]" (decoded.getD 0 (0, true)) (0x41, false)
  assertEq "utf8 stream[1]" (decoded.getD 1 (0, false)) (Util.utfInvalid, true)
  assertEq "utf8 stream[2]" (decoded.getD 2 (0, true)) (0xE9, false)
  assertEq "utf8 stream[3]" (decoded.getD 3 (0, false)) (Util.utfInvalid, true)
  assertEq "utf8 stream[4]" (decoded.getD 4 (0, true)) (0x28, false)
  assertEq "utf8 stream[5]" (decoded.getD 5 (0, true)) (0x1F600, false)
  assertEq "utf8 stream[6]" (decoded.getD 6 (0, false)) (Util.utfInvalid, true)

private def testEventDecoding : IO Unit := do
  -- Sign extension boundaries
  assertEq "u64ToInt32 0" (X11.u64ToInt32 0) 0
  assertEq "u64ToInt32 -1" (X11.u64ToInt32 0xFFFFFFFFFFFFFFFF) (-1)
  assertEq "u64ToInt32 -5" (X11.u64ToInt32 0xFFFFFFFFFFFFFFFB) (-5)
  assertEq "u64ToInt32 42" (X11.u64ToInt32 42) 42
  assertEq "u64ToInt32 Int32.max" (X11.u64ToInt32 0x7FFFFFFF) 2147483647
  assertEq "u64ToInt32 Int32.min" (X11.u64ToInt32 0xFFFFFFFF80000000) (-2147483648)
  assertEq "u64ToInt32 low32 neg" (X11.u64ToInt32 0xFFFFFF9C) (-100)

  let mkRaw (t w u0 u1 u2 u3 u4 u5 u6 u7 u8 u9 : UInt64) : X11.RawXEvent :=
    { evType := t, window := w, u0, u1, u2, u3, u4, u5, u6, u7, u8, u9 }

  -- ButtonPress / ButtonRelease with negative coords
  match X11.decodeRawXEvent (mkRaw X11.ButtonPress.toUInt64 100 0xFFFFFFFFFFFFFFF6 25 3 0x40 0 0 0 0 0 0) with
  | .buttonPress w x y b s =>
    assertEq "btnPress" (w, x, y, b, s) (100, -10, 25, 3, 0x40)
  | _ => assertTrue "expected buttonPress" false

  match X11.decodeRawXEvent (mkRaw X11.ButtonRelease.toUInt64 101 12 34 1 0 0 0 0 0 0 0) with
  | .buttonRelease w x y b s =>
    assertEq "btnRelease" (w, x, y, b, s) (101, 12, 34, 1, 0)
  | _ => assertTrue "expected buttonRelease" false

  -- ClientMessage with all 5 data longs
  match X11.decodeRawXEvent (mkRaw X11.ClientMessage.toUInt64 200 300 32 1 2 3 4 5 0 0 0) with
  | .clientMessage w mt fmt d0 d1 d2 d3 d4 =>
    assertEq "clientMessage" (w, mt, fmt, d0, d1, d2, d3, d4) (200, 300, 32, 1, 2, 3, 4, 5)
  | _ => assertTrue "expected clientMessage" false

  -- ConfigureRequest with all 9 fields including negative x/y
  match X11.decodeRawXEvent (mkRaw X11.ConfigureRequest.toUInt64 400 0x7F 0 800 600 2 999 1 0xFFFFFFFFFFFFFFCE 0xFFFFFFFFFFFFFFEC 0) with
  | .configureRequest w mask x y rw rh bw above detail =>
    assertEq "configureRequest" (w, mask, x, y, rw, rh, bw, above, detail) (400, 0x7F, -50, -20, 800, 600, 2, 999, 1)
  | _ => assertTrue "expected configureRequest" false

  -- ConfigureNotify
  match X11.decodeRawXEvent (mkRaw X11.ConfigureNotify.toUInt64 500 0xFFFFFFFFFFFFFFF0 10 1920 1080 0 0 0 0 0 0) with
  | .configureNotify w x y rw rh =>
    assertEq "configureNotify" (w, x, y, rw, rh) (500, -16, 10, 1920, 1080)
  | _ => assertTrue "expected configureNotify" false

  -- EnterNotify, Expose, FocusIn, KeyPress, MappingNotify, MapRequest, DestroyNotify
  match X11.decodeRawXEvent (mkRaw X11.EnterNotify.toUInt64 501 0 2 0 0 0 0 0 0 0 0) with
  | .enterNotify w mode detail => assertEq "enterNotify" (w, mode, detail) (501, 0, 2)
  | _ => assertTrue "expected enterNotify" false

  match X11.decodeRawXEvent (mkRaw X11.Expose.toUInt64 502 3 0 0 0 0 0 0 0 0 0) with
  | .expose w cnt => assertEq "expose" (w, cnt) (502, 3)
  | _ => assertTrue "expected expose" false

  match X11.decodeRawXEvent (mkRaw X11.FocusIn.toUInt64 503 0 0 0 0 0 0 0 0 0 0) with
  | .focusIn w => assertEq "focusIn" w 503
  | _ => assertTrue "expected focusIn" false

  match X11.decodeRawXEvent (mkRaw X11.KeyPress.toUInt64 504 38 0x41 0 0 0 0 0 0 0 0) with
  | .keyPress w kc st => assertEq "keyPress" (w, kc, st) (504, 38, 0x41)
  | _ => assertTrue "expected keyPress" false

  match X11.decodeRawXEvent (mkRaw X11.MappingNotify.toUInt64 505 1 8 248 0 0 0 0 0 0 0) with
  | .mappingNotify w req first cnt => assertEq "mappingNotify" (w, req, first, cnt) (505, 1, 8, 248)
  | _ => assertTrue "expected mappingNotify" false

  match X11.decodeRawXEvent (mkRaw X11.MapRequest.toUInt64 506 0 0 0 0 0 0 0 0 0 0) with
  | .mapRequest w => assertEq "mapRequest" w 506
  | _ => assertTrue "expected mapRequest" false

  match X11.decodeRawXEvent (mkRaw X11.DestroyNotify.toUInt64 507 0 0 0 0 0 0 0 0 0 0) with
  | .destroyNotify w => assertEq "destroyNotify" w 507
  | _ => assertTrue "expected destroyNotify" false

  -- MotionNotify, PropertyNotify, ResizeRequest, UnmapNotify, Other
  match X11.decodeRawXEvent (mkRaw X11.MotionNotify.toUInt64 508 10 20 100 200 123456789 0 0 0 0 0) with
  | .motionNotify w x y xr yr t => assertEq "motionNotify" (w, x, y, xr, yr, t) (508, 10, 20, 100, 200, 123456789)
  | _ => assertTrue "expected motionNotify" false

  match X11.decodeRawXEvent (mkRaw X11.PropertyNotify.toUInt64 509 39 1 0 0 0 0 0 0 0 0) with
  | .propertyNotify w atom st => assertEq "propertyNotify" (w, atom, st) (509, 39, 1)
  | _ => assertTrue "expected propertyNotify" false

  match X11.decodeRawXEvent (mkRaw X11.ResizeRequest.toUInt64 510 32 24 0 0 0 0 0 0 0 0) with
  | .resizeRequest w rw rh => assertEq "resizeRequest" (w, rw, rh) (510, 32, 24)
  | _ => assertTrue "expected resizeRequest" false

  match X11.decodeRawXEvent (mkRaw X11.UnmapNotify.toUInt64 511 1 0 0 0 0 0 0 0 0 0) with
  | .unmapNotify w se => assertEq "unmapNotify true" (w, se) (511, true)
  | _ => assertTrue "expected unmapNotify" false

  match X11.decodeRawXEvent (mkRaw X11.UnmapNotify.toUInt64 511 0 0 0 0 0 0 0 0 0 0) with
  | .unmapNotify w se => assertEq "unmapNotify false" (w, se) (511, false)
  | _ => assertTrue "expected unmapNotify" false

  match X11.decodeRawXEvent (mkRaw 99 512 0 0 0 0 0 0 0 0 0 0) with
  | .other t w => assertEq "other" (t, w) (99, 512)
  | _ => assertTrue "expected other" false

private def testSizeHintsAndLayouts : IO Unit := do
  let testMon := { createMon 0 0 with mx := 0, my := 0, mw := 1920, mh := 1080, wx := 0, wy := 20, ww := 1920, wh := 1060 }

  -- 1. Resize increments + base size
  let incClient : Client := {
    win := 1, x := 0, y := 20, w := 500, h := 500, bw := 1,
    basew := 4, baseh := 4, incw := 10, inch := 20, minw := 14, minh := 24
  }
  let (chg, _, _, cw, ch) := Pure.applySizeHintsPure incClient testMon 1920 1080 20 true true 0 20 503 503 false
  assertEq "applySizeHints incw" cw 494
  assertEq "applySizeHints inch" ch 484
  assertEq "applySizeHints changed" chg true

  -- 2. Unchanged geometry returns changed = false
  let (chg2, _, _, cw2, ch2) := Pure.applySizeHintsPure { incClient with w := 494, h := 484 } testMon 1920 1080 20 true true 0 20 494 484 false
  assertEq "applySizeHints unchanged" (chg2, cw2, ch2) (false, 494, 484)

  -- 3. Truncated modulo when w < basew and ignoring negative maxw/maxh
  let subBaseClient : Client := {
    win := 2, x := 0, y := 20, w := 50, h := 50, bw := 1,
    basew := 40, baseh := 40, incw := 10, inch := 10, minw := 0, minh := 0,
    maxw := -5, maxh := -5
  }
  let (_, _, _, sbw, sbh) := Pure.applySizeHintsPure subBaseClient testMon 1920 1080 20 true true 0 20 33 33 false
  assertEq "applySizeHints tmod below basew" sbw 40
  assertEq "applySizeHints tmod below baseh" sbh 40

  -- 4. Aspect ratio clamping (both wide > maxa and tall > 1/mina)
  let aspectClient : Client := {
    win := 3, x := 10, y := 30, w := 200, h := 200, bw := 1,
    mina := 1.0, maxa := 2.0, minw := 50, minh := 50, maxw := 800, maxh := 600
  }
  let (_, _, _, aw, ah) := Pure.applySizeHintsPure aspectClient testMon 1920 1080 20 true true 10 30 600 100 false
  assertEq "applySizeHints aspect wide clamped" (aw, ah) (200, 100)
  let (_, _, _, aw2, ah2) := Pure.applySizeHintsPure aspectClient testMon 1920 1080 20 true true 10 30 100 500 false
  assertEq "applySizeHints aspect tall clamped" (aw2, ah2) (100, 100)

  -- 5. Max size clamping & bh minimum floor
  let (_, _, _, mw, mh) := Pure.applySizeHintsPure aspectClient testMon 1920 1080 20 true true 10 30 1000 1000 false
  assertEq "applySizeHints max clamp" (mw, mh) (800, 600)
  let bareClient : Client := { win := 4, x := 0, y := 20, w := 100, h := 100, bw := 1 }
  let (_, _, _, fw, fh) := Pure.applySizeHintsPure bareClient testMon 1920 1080 24 false true 0 20 0 (-10) false
  assertEq "applySizeHints bh floor" (fw, fh) (24, 24)
  -- Extreme tiny aspect ratio still guarantees w >= 1 and h >= 1
  let tinyAspectClient : Client := { win := 6, x := 0, y := 20, w := 50, h := 50, bw := 1, mina := 0.0001, maxa := 0.0001 }
  let (_, _, _, taw, tah) := Pure.applySizeHintsPure tinyAspectClient testMon 1920 1080 20 true true 0 20 50 50 false
  assertTrue "applySizeHints tiny aspect positive dims" (taw >= 1 && tah >= 1)
  -- floatToNonnegInt edge cases: negative, NaN, Inf, huge
  assertEq "floatToNonnegInt neg" (Util.floatToNonnegInt (-42.5)) 0
  assertEq "floatToNonnegInt nan" (Util.floatToNonnegInt (0.0 / 0.0)) 0
  assertEq "floatToNonnegInt inf" (Util.floatToNonnegInt (1.0 / 0.0)) 0
  assertEq "floatToNonnegInt huge" (Util.floatToNonnegInt 1.0e30) 2147483647
  assertEq "floatToNonnegInt normal" (Util.floatToNonnegInt 123.9) 123

  -- 6. Edge clamping: interact vs non-interact and floatborderpx
  let floatClient : Client := {
    win := 5, x := 0, y := 20, w := 200, h := 100, bw := 1,
    isfloating := true, hasfloatbw := true, floatborderpx := 5
  }
  let (_, cxOff, cyOff, _, _) := Pure.applySizeHintsPure floatClient testMon 1920 1080 20 true true 2000 1200 200 100 false
  assertEq "applySizeHints non-interact clamp right/bottom with floatbw" (cxOff, cyOff) (1920 - 210, 1080 - 110)
  let (_, cxNeg, cyNeg, _, _) := Pure.applySizeHintsPure floatClient testMon 1920 1080 20 true true (-500) (-500) 200 100 false
  assertEq "applySizeHints non-interact clamp left/top" (cxNeg, cyNeg) (0, 20)
  let (_, ixOff, iyOff, _, _) := Pure.applySizeHintsPure floatClient testMon 1920 1080 20 true true 2000 1200 200 100 true
  assertEq "applySizeHints interact clamp right/bottom with floatbw" (ixOff, iyOff) (1920 - 210, 1080 - 110)
  let (_, ixNeg, iyNeg, _, _) := Pure.applySizeHintsPure floatClient testMon 1920 1080 20 true true (-500) (-500) 200 100 true
  assertEq "applySizeHints interact clamp left/top" (ixNeg, iyNeg) (0, 0)

  -- 7. Tile geometry invariants across n = 0..8, nmaster = 0..4, multiple mfacts
  for n in [0:9] do
    for nm in [0:5] do
      for mfact in #[0.05, 0.25, 0.55, 0.95] do
        let bws := Array.replicate n (1 : Int)
        let geoms := Pure.computeTileGeoms 10 30 1900 1050 (Int.ofNat nm) mfact bws
        assertEq s!"tile size n={n} nm={nm}" geoms.size n
        for (gx, gy, gw, gh) in geoms do
          assertTrue s!"tile x in bounds n={n} nm={nm}" (gx >= 10 && gx + gw + 2 <= 1910)
          assertTrue s!"tile y in bounds n={n} nm={nm}" (gy >= 30 && gy + gh + 2 <= 1080)
          assertTrue s!"tile positive dims n={n} nm={nm}" (gw > 0 && gh > 0)

  -- 8. Exact tile geometry spot checks
  let geoms := Pure.computeTileGeoms 0 20 1920 1060 1 0.55 #[1, 1, 1]
  assertEq "tile count" geoms.size 3
  assertEq "tile master" (geoms.getD 0 (0, 0, 0, 0)) (0, 20, 1054, 1058)
  assertEq "tile stack 1" (geoms.getD 1 (0, 0, 0, 0)) (1056, 20, 862, 528)
  assertEq "tile stack 2" (geoms.getD 2 (0, 0, 0, 0)) (1056, 550, 862, 528)

  -- 9. Noborder, monocle label, scalePolygon edge cases
  assertEq "noborder single tiled" (Pure.computeNoBorder true .tile false false 100 100 1) (102, 102, 0)
  assertEq "noborder multi tiled" (Pure.computeNoBorder false .tile false false 100 100 1) (100, 100, 1)
  assertEq "noborder monocle" (Pure.computeNoBorder false .monocle false false 100 100 1) (102, 102, 0)
  assertEq "noborder floating" (Pure.computeNoBorder true .tile false true 100 100 1) (100, 100, 1)
  assertEq "noborder fullscreen" (Pure.computeNoBorder true .monocle true false 100 100 0) (100, 100, 0)
  assertEq "noborder float layout" (Pure.computeNoBorder true .floating false false 100 100 1) (100, 100, 1)

  assertEq "monocle label" (Pure.computeMonocleLabel [10, 20, 30] (some 20)) "[M] [2/3]"
  assertEq "monocle label fallback" (Pure.computeMonocleLabel [10, 20] (some 99)) "[M] [1/2]"
  assertEq "monocle label empty" (Pure.computeMonocleLabel [] none) "[M] [0/0]"

  let scaled := Pure.scalePolygon 10 20 4 8 8 16 true Config.stickyicon
  assertEq "scalePolygon[0]" (scaled.getD 0 (0, 0)) (10, 20)
  assertEq "scalePolygon[2]" (scaled.getD 2 (0, 0)) (18, 36)
  let scaledOutline := Pure.scalePolygon 10 20 4 8 8 16 false Config.stickyicon
  assertEq "scalePolygon outline[2]" (scaledOutline.getD 2 (0, 0)) (17, 35)
  let scaledZero := Pure.scalePolygon 5 6 0 0 10 10 true #[(1, 2)]
  assertEq "scalePolygon zero bbox safe" (scaledZero.getD 0 (0, 0)) (15, 26)

private def testRulesMonitorsAndPertag : IO Unit := do
  -- Rules matching
  let rFirefox := Pure.applyRulesPure Config.rules "firefox" "Navigator" "Mozilla" 2 Config.tagMask Config.spTagMask
  assertEq "firefox tags" rFirefox.tags 1
  assertEq "firefox hasRuleTags" rFirefox.hasRuleTags true
  assertEq "firefox floating" rFirefox.isFloating false
  assertEq "firefox floatBorderPx" rFirefox.floatBorderPx (some 3)

  let rFloaty := Pure.applyRulesPure Config.rules "ghostty" "floatyghostty" "tmux" 1 Config.tagMask Config.spTagMask
  assertEq "floaty tags" rFloaty.tags (Config.spTag 1)
  assertEq "floaty floating" rFloaty.isFloating true
  assertEq "floaty geom" (rFloaty.floatX, rFloaty.floatY, rFloaty.floatW, rFloaty.floatH)
    (some 192, some 108, some 1536, some 864)

  -- Multi-rule match: Thunar matches both class "Thunar" and instance "thunar"
  let rThunar := Pure.applyRulesPure Config.rules "Thunar" "thunar" "Files" 2 Config.tagMask Config.spTagMask
  assertEq "thunar multi-rule spTag 0" rThunar.tags (Config.spTag 0)
  assertEq "thunar multi-rule floating" rThunar.isFloating true

  let rDefault := Pure.applyRulesPure Config.rules "unknown" "unknown" "title" (4 ||| Config.spTag 0) Config.tagMask Config.spTagMask
  assertEq "default strips spTagMask" rDefault.tags 4
  assertEq "default hasRuleTags" rDefault.hasRuleTags false

  let emptyNeedleRule : Rule := {
    cls := some "", instanceName := none, title := none,
    tags := 4, isFloating := true, monitor := 2,
    floatX := -1, floatY := -1, floatW := -1, floatH := -1, floatBorderPx := -1
  }
  let rEmpty := Pure.applyRulesPure #[emptyNeedleRule] "AnyClass" "inst" "title" 1 Config.tagMask Config.spTagMask
  assertEq "empty needle rule tags" rEmpty.tags 4
  assertEq "empty needle rule floating" rEmpty.isFloating true
  assertEq "empty needle rule monitor" rEmpty.targetMonNum (some 2)
  assertEq "empty needle rule neg floatX" rEmpty.floatX none
  assertEq "empty needle rule neg floatBorderPx" rEmpty.floatBorderPx none

  -- Focus stack
  assertEq "focusStack +1" (Pure.selectFocusStack [1, 2, 3] 2 1) (some 3)
  assertEq "focusStack +1 wrap" (Pure.selectFocusStack [1, 2, 3] 3 1) (some 1)
  assertEq "focusStack -1" (Pure.selectFocusStack [1, 2, 3] 2 (-1)) (some 1)
  assertEq "focusStack -1 wrap" (Pure.selectFocusStack [1, 2, 3] 1 (-1)) (some 3)
  assertEq "focusStack single +1" (Pure.selectFocusStack [1] 1 1) (some 1)
  assertEq "focusStack single -1" (Pure.selectFocusStack [1] 1 (-1)) (some 1)
  assertEq "focusStack empty +1" (Pure.selectFocusStack [] 1 1) none
  assertEq "focusStack empty -1" (Pure.selectFocusStack [] 1 (-1)) none
  assertEq "focusStack missing sel +1" (Pure.selectFocusStack [10, 20] 99 1) (some 10)
  assertEq "focusStack missing sel -1" (Pure.selectFocusStack [10, 20] 99 (-1)) (some 20)

  -- Monitors & systray pinning
  assertEq "dirToMon 0" (Pure.dirToMonIdx 0 0 1) 0
  assertEq "dirToMon +1 wrap" (Pure.dirToMonIdx 2 1 1) 0
  assertEq "dirToMon -1 wrap" (Pure.dirToMonIdx 2 0 (-1)) 1
  assertEq "dirToMon oob curIdx" (Pure.dirToMonIdx 3 99 (-1)) 2
  assertEq "rectToMon right" (Pure.rectToMonIdx #[(0, 0, 1920, 1080), (1920, 0, 1920, 1080)] 0 2000 100 100 100) 1
  assertEq "rectToMon disjoint fallback" (Pure.rectToMonIdx #[(0, 0, 1920, 1080), (1920, 0, 1920, 1080)] 1 (-500) (-500) 10 10) 1
  assertEq "systrayToMon sloppy" (Pure.systrayToMonIdx 3 2 0 true) 2
  assertEq "systrayToMon pinned ok" (Pure.systrayToMonIdx 3 0 2 true) 1
  assertEq "systrayToMon failFirst true" (Pure.systrayToMonIdx 2 1 5 true) 0
  assertEq "systrayToMon failFirst false" (Pure.systrayToMonIdx 2 0 5 false) 1
  assertEq "systrayToMon zero mons" (Pure.systrayToMonIdx 0 0 1 true) 0
  assertEq "systrayWidth disabled" (Pure.computeSystrayWidth [20, 20] 2 false) 1
  assertEq "systrayWidth empty" (Pure.computeSystrayWidth [] 2 true) 1
  assertEq "systrayWidth 2 icons" (Pure.computeSystrayWidth [20, 20] 2 true) 46

  -- Pertag view & toggleView transitions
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

  let tv1 := Pure.pertagOnToggleView pt1 (((1 : UInt32) <<< 2) ||| ((1 : UInt32) <<< 4)) 10
  assertEq "pertagOnToggleView keeps curTag when still set" tv1.curTag 3
  let tv2 := Pure.pertagOnToggleView tv1 ((1 : UInt32) <<< 4) 10
  assertEq "pertagOnToggleView switches to first remaining bit" tv2.curTag 5
  assertEq "pertagOnToggleView records prevTag" tv2.prevTag 3
  let tvFromAll := Pure.pertagOnToggleView ptAll ((1 : UInt32) <<< 3) 10
  assertEq "pertagOnToggleView from curTag=0" tvFromAll.curTag 4
  let tvSpOnly := Pure.pertagOnToggleView pt1 (Config.spTag 0) 10
  assertEq "pertagOnToggleView scratchpad-only stays in bounds" tvSpOnly.curTag 0
  let allRegular : UInt32 := ((1 : UInt32) <<< 10) - 1
  let tvAllRegular := Pure.pertagOnToggleView pt1 allRegular 10
  assertEq "pertagOnToggleView all regular tags -> curTag 0" tvAllRegular.curTag 0

  -- Modifier mask & Xinerama dedup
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
  assertEq "computeNumlockMask multi key/mod" (Pure.computeNumlockMask 77 2 #[0, 0, 0, 0, 0, 0, 0, 0, 12, 77, 0, 0, 0, 0, 0, 0]) X11.Mod2Mask

  -- Motion throttling: initial event, normal rate, 32-bit wraparound, zero rate
  assertEq "throttle first t=0" (Pure.shouldThrottleMotion 0 0 120) false
  assertEq "throttle first t=5" (Pure.shouldThrottleMotion 0 5 120) false
  assertEq "throttle within 8ms" (Pure.shouldThrottleMotion 1000 1008 120) true
  assertEq "throttle past 8ms" (Pure.shouldThrottleMotion 1000 1009 120) false
  assertEq "throttle 32-bit wrap within 8ms" (Pure.shouldThrottleMotion 0xFFFFFFFF 5 120) true
  assertEq "throttle 32-bit wrap past 8ms" (Pure.shouldThrottleMotion 0xFFFFFFFF 9 120) false
  assertEq "throttle zero refreshrate" (Pure.shouldThrottleMotion 1000 1001 0) false

private def testConfigParity : IO Unit := do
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
  assertEq "taglayouts.size == tags.size" Config.taglayouts.size Config.tags.size
  assertEq "emoji flag" (Config.emoji.getD 1 "") "--max-recent"

  let mut seenBtns : Array (ClickTarget × UInt32 × UInt32) := #[]
  for b in Config.buttons do
    let key := (b.click, b.mask, b.button)
    assertTrue s!"no duplicate button {repr b.click} {b.mask} {b.button}" (!seenBtns.contains key)
    seenBtns := seenBtns.push key

  let m0 := createMon 0 0
  assertEq "createMon lt0" m0.lt0 .monocle
  assertEq "createMon lt1" m0.lt1 .floating

/-- Direct live X11/Xft/Fontconfig/POSIX FFI tests (invoked with `--x11` under a real/headless X server). -/
private def testLiveX11AndDrw : IO Unit := do
  let _ ← X11.setLocaleCtype
  X11.setupSigchld
  let some dpy ← X11.openDisplay ""
    | throw <| IO.userError "FAIL --x11: cannot open DISPLAY"
  try
    let screen ← X11.defaultScreen dpy
    let root ← X11.rootWindow dpy screen
    let sw := (← X11.displayWidth dpy screen).toInt
    let sh := (← X11.displayHeight dpy screen).toInt
    assertTrue "x11 screen dims > 0" (sw > 0 && sh > 0)

    -- 1. Drw creation, font loading (including nonexistent font skipped), schemes, geometry, text
    let drw ← Drw.create dpy screen root 400 30
    let fonts ← Drw.fontsetCreate drw #["nonexistent-font-xyz-99999:size=10", "monospace:size=10"]
    assertTrue "drw loaded fallback font" (!fonts.isEmpty)
    let (nfg, nbg, nbd) := Config.normColors
    let scm ← Drw.scmCreate drw nfg nbg nbd
    Drw.setScheme drw scm

    assertEq "drw empty width" (← Drw.fontsetGetWidth drw "") 0
    let asciiW ← Drw.fontsetGetWidth drw "Hello, world!"
    assertTrue "drw ascii width > 0" (asciiW > 0)
    let clampZero ← Drw.fontsetGetWidthClamp drw "Hello, world!" 0
    assertEq "drw clamp 0" clampZero 0
    let clampSmall ← Drw.fontsetGetWidthClamp drw "Hello, world!" 10
    assertTrue "drw clamp small <= 10" (clampSmall <= 10 && clampSmall > 0)
    let clampLarge ← Drw.fontsetGetWidthClamp drw "Hello, world!" 5000
    assertEq "drw clamp large == full width" clampLarge asciiW

    -- Emoji / fallback font + CJK + combining marks width & render
    let emojiW ← Drw.fontsetGetWidth drw "🚀 café 日本語 e\u0301"
    assertTrue "drw emoji/unicode width > 0" (emojiW > 0)

    -- Render normal, inverted, overflow with ellipsis, tiny width < lpad, width < ellipsisW, zero width
    let endX1 ← Drw.text drw 0 0 200 24 8 "Hello, world!" false
    assertEq "drw render full box returns x+w" endX1 200
    let endX2 ← Drw.text drw 10 0 200 24 8 "Hello, world!" true
    assertEq "drw render inverted returns x+w" endX2 210
    let endX3 ← Drw.text drw 0 0 30 24 4 "A very long window title that must trigger ellipsis truncation 🚀" false
    assertEq "drw render overflow returns x+w" endX3 30
    let endX4 ← Drw.text drw 5 0 4 24 10 "tiny" false
    assertEq "drw render w < lpad returns x+w" endX4 9
    let endX5 ← Drw.text drw 0 0 1 24 0 "tiny" false
    assertEq "drw render w < ellipsisW returns x+w" endX5 1
    let endX6 ← Drw.text drw 0 0 0 24 0 "zero-w" false
    assertEq "drw render w == 0 returns 0" endX6 0

    -- Drawing primitives + resize (including clamped <= 0 resize) + map
    Drw.rect drw 0 0 20 10 true false
    Drw.rect drw 2 2 16 8 false true
    Drw.polygon drw 0 0 4 8 8 16 Config.stickyicon X11.Nonconvex true
    Drw.polygon drw 10 0 4 8 8 16 Config.stickyicon X11.Nonconvex false
    Drw.resize drw 0 (-5)
    assertEq "drw resize clamps w >= 1" (← drw.w.get) 1
    assertEq "drw resize clamps h >= 1" (← drw.h.get) 1
    Drw.resize drw 320 28

    -- 2. X11 property, text, hints, transient, protocols, and state FFI round-trips
    let w ← X11.createSimpleWindow dpy root 10 20 300 200 2 0 0
    X11.sync dpy false

    -- Missing properties must not crash or read uninitialized memory
    let utf8Atom ← X11.internAtom dpy "UTF8_STRING"
    let netWmName ← X11.internAtom dpy "_NET_WM_NAME"
    let wmStateAtom ← X11.internAtom dpy "WM_STATE"
    let xembedInfoAtom ← X11.internAtom dpy "_XEMBED_INFO"
    let wmDeleteAtom ← X11.internAtom dpy "WM_DELETE_WINDOW"

    assertEq "missing text prop" (← X11.getTextProp dpy w netWmName) none
    assertEq "missing WM_NAME" (← X11.getTextProp dpy w X11.XA_WM_NAME) none
    assertEq "missing transient" (← X11.getTransientForHint dpy w) none
    assertEq "missing WM_HINTS" (← X11.getWMHints dpy w) none
    assertEq "missing WM_PROTOCOLS" (← X11.getWMProtocols dpy w) #[]
    assertEq "missing WM_STATE" (← X11.getState dpy w wmStateAtom) (-1)
    assertEq "missing _XEMBED_INFO flags" (← X11.getXembedInfoFlags dpy w xembedInfoAtom) none
    assertEq "missing class hint" (← X11.getClassHint dpy w) ("", "")

    -- Text properties: XA_STRING, UTF8_STRING, >255-byte truncation, and invalid UTF-8 bytes
    X11.storeName dpy w "classic-title"
    assertEq "XA_STRING text prop" (← X11.getTextProp dpy w X11.XA_WM_NAME) (some "classic-title")
    X11.changePropString dpy w netWmName utf8Atom "UTF-8 🚀 café"
    assertEq "UTF8_STRING text prop" (← X11.getTextProp dpy w netWmName) (some "UTF-8 🚀 café")
    let longTitle := String.ofList (List.replicate 320 'x')
    X11.storeName dpy w longTitle
    let some truncTitle ← X11.getTextProp dpy w X11.XA_WM_NAME
      | throw <| IO.userError "FAIL: expected truncated title"
    assertEq "long text prop truncated to 255" truncTitle.length 255
    -- Invalid UTF-8 bytes via changePropBytes -> getTextProp -> Drw.fontsetGetWidth & Drw.text
    X11.changePropertyBytesRaw dpy.raw w X11.XA_WM_NAME 31 false (ByteArray.mk #[0x61, 0xFF, 0xFE, 0x62])
    let some badTitle ← X11.getTextProp dpy w X11.XA_WM_NAME
      | throw <| IO.userError "FAIL: expected invalid-utf8 title"
    let badW ← Drw.fontsetGetWidth drw badTitle
    assertTrue "drw invalid utf8 width > 0" (badW > 0)
    let badClamp ← Drw.fontsetGetWidthClamp drw badTitle 10
    assertTrue "drw invalid utf8 clamp <= 10" (badClamp <= 10 && badClamp > 0)
    let endBad1 ← Drw.text drw 0 0 100 24 4 badTitle false
    assertEq "drw invalid utf8 render returns x+w" endBad1 100
    let endBad2 ← Drw.text drw 0 0 12 24 0 badTitle false
    assertEq "drw invalid utf8 narrow overflow returns x+w" endBad2 12

    -- Transient-for hint: None (0) vs valid parent window
    X11.setTransientForHint dpy w X11.noneWin
    assertEq "transient None returns none" (← X11.getTransientForHint dpy w) none
    X11.setTransientForHint dpy w root
    assertEq "transient root returns some root" (← X11.getTransientForHint dpy w) (some root)

    -- Class hint & fixed WM_NORMAL_HINTS & WM_STATE
    X11.setClassHint dpy w "myinst" "MyClass"
    assertEq "class hint roundtrip" (← X11.getClassHint dpy w) ("MyClass", "myinst")
    X11.setWMNormalHintsFixed dpy w 333 222
    let nh ← X11.getWMNormalHints dpy w
    assertEq "normal hints min/max" (nh.minw, nh.minh, nh.maxw, nh.maxh) (333, 222, 333, 222)
    X11.changePropWMState dpy w wmStateAtom X11.IconicState.toNat.toUInt64
    assertEq "WM_STATE IconicState" (← X11.getState dpy w wmStateAtom) X11.IconicState

    -- _XEMBED_INFO 1-item (malformed) vs 2-item [0, 0] vs [0, 1]
    X11.changePropertyU32Raw dpy.raw w xembedInfoAtom xembedInfoAtom false #[0]
    assertEq "xembed 1-item none" (← X11.getXembedInfoFlags dpy w xembedInfoAtom) none
    X11.changePropertyU32Raw dpy.raw w xembedInfoAtom xembedInfoAtom false #[0, 0]
    assertEq "xembed [0,0] some 0" (← X11.getXembedInfoFlags dpy w xembedInfoAtom) (some 0)
    X11.changePropertyU32Raw dpy.raw w xembedInfoAtom xembedInfoAtom false #[0, 1]
    assertEq "xembed [0,1] some 1" (← X11.getXembedInfoFlags dpy w xembedInfoAtom) (some 1)
    assertEq "getAtomProp xembed [0,1]" (← X11.getAtomProp dpy w xembedInfoAtom xembedInfoAtom true) 1

    -- WM_PROTOCOLS roundtrip
    let wmProtoAtom ← X11.internAtom dpy "WM_PROTOCOLS"
    X11.changePropAtoms dpy w wmProtoAtom false #[wmDeleteAtom]
    assertEq "WM_PROTOCOLS roundtrip" (← X11.getWMProtocols dpy w) #[wmDeleteAtom]

    -- Map drawable onto test window
    Drw.map drw w 0 0 200 28

    -- 3. POSIX spawnWait under SIGCHLD=SIG_IGN: exit status & child subprocess works
    let stOk ← X11.spawnWait dpy #["/bin/sh", "-c", "true && (exit 0)"]
    assertEq "spawnWait exit 0" stOk 0
    let stFail ← X11.spawnWait dpy #["/bin/sh", "-c", "exit 7"]
    assertTrue "spawnWait non-zero status" (stFail != 0)
    -- Verify child process can itself spawn & wait on a grandchild under python3
    let stPy ← X11.spawnWait dpy #["python3", "-c", "import subprocess; subprocess.run(['true'], check=True)"]
    assertEq "spawnWait child subprocess ok under SIGCHLD" stPy 0

    -- Verify isExecutable rejects directories and accepts executable regular files
    assertEq "isExecutable rejects /tmp dir" (← X11.isExecutable "/tmp") false
    assertEq "isExecutable accepts /bin/sh" (← X11.isExecutable "/bin/sh") true

    X11.destroyWindow dpy w
    Drw.scmFree drw scm
    Drw.free drw
  finally
    X11.closeDisplay dpy
  IO.println "All dwm-lean live X11/Drw/FFI tests passed!"

def main (args : List String) : IO UInt32 := do
  if args == ["--x11"] then
    testLiveX11AndDrw
    return 0

  -- 1. Util & UTF-8 decoding
  assertEq "maxInt" (Util.maxInt 3 7) 7
  assertEq "minInt" (Util.minInt 3 7) 3
  assertTrue "betweenInt true" (Util.betweenInt 5 1 10)
  assertTrue "betweenInt false" (!Util.betweenInt 11 1 10)
  testUtf8

  -- 2. Event decoding & sign extension
  testEventDecoding

  -- 3. Config parity
  testConfigParity

  -- 4. Size hints, tile layout, noborder, monocle, polygon scaling
  testSizeHintsAndLayouts

  -- 5. Rules, focus stack, monitors, systray, pertag, masks
  testRulesMonitorsAndPertag

  IO.println "All dwm-lean tests passed!"
  return 0
