namespace Dwm.Util

def version : String := "6.8"

def maxInt (a b : Int) : Int :=
  if a > b then a else b

def minInt (a b : Int) : Int :=
  if a < b then a else b

def betweenInt (x a b : Int) : Bool :=
  a ≤ x && x ≤ b

/-- Safely convert a finite positive `Float` to a non-negative `Int`, clamped to `Int32` range.
    Avoids C undefined behavior from `Float.toUInt64` on negative, NaN, infinite, or huge values. -/
def floatToNonnegInt (f : Float) : Int :=
  if !f.isFinite || f <= 0.0 then 0
  else if f >= 2147483647.0 then 2147483647
  else Int.ofNat f.toUInt64.toNat

def die (msg : String) : IO α := do
  IO.eprintln msg
  IO.Process.exit 1

def utfInvalid : UInt32 := 0xFFFD

def utf8Len (lead : UInt8) : Nat :=
  let b := lead.toNat >>> 3
  if b < 16 then 1
  else if b < 24 then 0
  else if b < 28 then 2
  else if b < 30 then 3
  else if b == 30 then 4
  else 0

private def utf8LeadMask (len : Nat) : UInt32 :=
  match len with
  | 1 => 0x7F
  | 2 => 0x1F
  | 3 => 0x0F
  | 4 => 0x07
  | _ => 0

private def utf8Overlong (len : Nat) : UInt32 :=
  match len with
  | 1 => 0x0
  | 2 => 0x80
  | 3 => 0x0800
  | 4 => 0x10000
  | _ => 0

/-- Decode one UTF-8 codepoint starting at `pos` in `bytes`.
    Returns `(codepoint, bytesConsumed, isError)`.
    Mirrors `drw.c:utf8decode` and guarantees `bytesConsumed >= 1` when `pos < bytes.size`. -/
def utf8Decode (bytes : ByteArray) (pos : Nat) : UInt32 × Nat × Bool :=
  if h : pos < bytes.size then
    let b0 := bytes[pos]'h
    let len := utf8Len b0
    if len == 0 then
      (utfInvalid, 1, true)
    else
      let cp0 : UInt32 := b0.toUInt32 &&& utf8LeadMask len
      let rec loop (i : Nat) (cp : UInt32) : UInt32 × Nat × Bool :=
        if i < len then
          if h2 : pos + i < bytes.size then
            let bi := bytes[pos + i]'h2
            if (bi &&& 0xC0) != 0x80 then
              (utfInvalid, i, true)
            else
              loop (i + 1) ((cp <<< 6) ||| (bi &&& 0x3F).toUInt32)
          else
            (utfInvalid, i, true)
        else
          if cp > 0x10FFFF || (cp >>> 11) == 0x1B || cp < utf8Overlong len then
            (utfInvalid, len, true)
          else
            (cp, len, false)
      loop 1 cp0
  else
    (utfInvalid, 0, true)

end Dwm.Util
