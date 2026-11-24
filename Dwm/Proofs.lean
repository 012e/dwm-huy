import Std.Tactic.BVDecide
import X11
import Dwm.Pure
import Dwm.Config
import Dwm.Util

namespace Dwm.Proofs

theorem cleanMask_idem (n m : UInt32) :
    Pure.cleanMask n (Pure.cleanMask n m) = Pure.cleanMask n m := by
  unfold Pure.cleanMask
  bv_decide

theorem cleanMask_strips_lock (n m : UInt32) :
    (Pure.cleanMask n m &&& X11.LockMask) = 0 := by
  unfold Pure.cleanMask X11.LockMask
  bv_decide

theorem cleanMask_strips_numlock (n m : UInt32) :
    (Pure.cleanMask n m &&& n) = 0 := by
  unfold Pure.cleanMask
  bv_decide

theorem intersect_nonneg (x y w h mx my mw mh : Int) :
    0 ≤ Pure.intersect x y w h mx my mw mh := by
  unfold Pure.intersect
  have hdx : 0 ≤ Util.maxInt 0 (Util.minInt (x + w) (mx + mw) - Util.maxInt x mx) := by
    unfold Util.maxInt; split <;> omega
  have hdy : 0 ≤ Util.maxInt 0 (Util.minInt (y + h) (my + mh) - Util.maxInt y my) := by
    unfold Util.maxInt; split <;> omega
  exact Int.mul_nonneg hdx hdy

theorem spTag_disjoint_regular (i t : Nat) (hi : i < 3) (ht : t < 10) :
    (Config.spTag i &&& ((1 : UInt32) <<< t.toUInt32)) = 0 := by
  have hfin : ∀ (a : Fin 3) (b : Fin 10),
      (Config.spTag a.val &&& ((1 : UInt32) <<< b.val.toUInt32)) = 0 := by
    decide
  exact hfin ⟨i, hi⟩ ⟨t, ht⟩

theorem dirToMonIdx_lt (count curIdx : Nat) (dir : Int) (h : 0 < count) :
    Pure.dirToMonIdx count curIdx dir < count := by
  unfold Pure.dirToMonIdx
  have h0 : (count == 0) = false := by simp [Nat.ne_of_gt h]
  simp only [h0, Bool.false_eq_true, ↓reduceIte]
  split
  · split
    · assumption
    · exact h
  · split
    · omega
    · simp_all only [Bool.or_eq_true, beq_iff_eq, decide_eq_true_eq, not_or, Nat.not_le]
      omega

theorem utf8Decode_pos_progress (bytes : ByteArray) (pos : Nat) (h : pos < bytes.size) :
    (Util.utf8Decode bytes pos).2.1 ≥ 1 := by
  unfold Util.utf8Decode
  simp only [h, ↓reduceDIte]
  split
  · decide
  · next hne =>
    have hlen : Util.utf8Len bytes[pos] ≥ 1 := by
      have : Util.utf8Len bytes[pos] ≠ 0 := by simpa using hne
      omega
    suffices ∀ i cp, 1 ≤ i → (Util.utf8Decode.loop bytes pos (Util.utf8Len bytes[pos]) i cp).2.1 ≥ 1 by
      exact this 1 _ (Nat.le_refl 1)
    intro i cp hi
    fun_induction Util.utf8Decode.loop bytes pos (Util.utf8Len bytes[pos]) i cp
    all_goals first | exact hi | exact hlen | exact ‹1 ≤ _ + 1 → _› (Nat.succ_pos _)

theorem pertagOnView_in_bounds (p : Pertag) (rawArg maskedTagset : UInt32) (n : Nat)
    (hp : p.prevTag ≤ n) :
    (Pure.pertagOnView p rawArg maskedTagset n).curTag ≤ n := by
  unfold Pure.pertagOnView
  split
  · split
    · dsimp only; omega
    · dsimp only; split <;> omega
  · exact hp

theorem pertagOnToggleView_in_bounds (p : Pertag) (newTagset : UInt32) (n : Nat)
    (hp : p.curTag ≤ n) :
    (Pure.pertagOnToggleView p newTagset n).curTag ≤ n := by
  unfold Pure.pertagOnToggleView
  dsimp only
  generalize (if (n == 0) = true then (0 : UInt32) else if n < 32 then ((1 : UInt32) <<< n.toUInt32) - 1 else 0xFFFFFFFF) = allRegularMask
  split
  · dsimp only; omega
  · split
    · dsimp only; split <;> omega
    · exact hp

theorem floatToNonnegInt_nonneg (f : Float) :
    0 ≤ Util.floatToNonnegInt f := by
  unfold Util.floatToNonnegInt
  split
  · omega
  · split
    · omega
    · exact Int.natCast_nonneg _

theorem applySizeHintsPure_pos_dims
    (c : Client) (mon : Monitor) (sw sh bh : Int) (resizehints : Bool)
    (layoutHasArrange : Bool) (x y w h : Int) (interact : Bool) :
    let res := Pure.applySizeHintsPure c mon sw sh bh resizehints layoutHasArrange x y w h interact
    1 ≤ res.2.2.2.1 ∧ 1 ≤ res.2.2.2.2 := by
  unfold Pure.applySizeHintsPure
  dsimp only
  constructor <;> (unfold Util.maxInt; split <;> omega)

theorem computeNumlockMask_zero (maxK : Nat) (modmap : Array UInt8) :
    Pure.computeNumlockMask 0 maxK modmap = 0 := by
  unfold Pure.computeNumlockMask
  simp

theorem uniqueRects_size_le (rects : Array X11.RawRect) :
    (Pure.uniqueRects rects).size ≤ rects.size := by
  unfold Pure.uniqueRects
  rw [← Array.foldl_toList]
  suffices ∀ (xs : List X11.RawRect) (acc : Array X11.RawRect),
      (xs.foldl (fun a r => if a.contains r then a else a.push r) acc).size ≤ acc.size + xs.length by
    simpa using this rects.toList #[]
  intro xs acc
  induction xs generalizing acc with
  | nil => simp
  | cons x xs ih =>
    simp only [List.foldl_cons, List.length_cons]
    split
    · exact Nat.le_trans (ih acc) (by omega)
    · have := ih (acc.push x)
      simp only [Array.size_push] at this
      omega

theorem selectFocusStack_single (w : X11.Window) (delta : Int) :
    Pure.selectFocusStack [w] w delta = some w := by
  unfold Pure.selectFocusStack
  split <;> simp

theorem selectFocusStack_nil (sel : X11.Window) (delta : Int) :
    Pure.selectFocusStack [] sel delta = none := by
  unfold Pure.selectFocusStack
  split <;> simp

theorem shouldThrottleMotion_first (curTime refreshrate : UInt64) :
    Pure.shouldThrottleMotion 0 curTime refreshrate = false := by
  unfold Pure.shouldThrottleMotion
  simp

theorem shouldThrottleMotion_zero_rate (lastTime curTime : UInt64) :
    Pure.shouldThrottleMotion lastTime curTime 0 = false := by
  unfold Pure.shouldThrottleMotion
  simp

end Dwm.Proofs
