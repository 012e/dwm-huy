import X11
import Dwm.Types
import Dwm.Util

namespace Dwm.Config

def borderpx : Int := 1
def snap : Int := 32

def systraypinning : Nat := 0
def systrayonleft : Nat := 0
def systrayspacing : Int := 2
def systraypinningfailfirst : Bool := true
def showsystray : Bool := true

def showbar : Bool := true
def topbar : Bool := true

def fonts : Array String := #["Iosevka Nerd Font:size=13.5"]
def dmenufont : String := "Iosevka Nerd Font:size=50"

def colGray1 : String := "#222222"
def colGray2 : String := "#444444"
def colGray3 : String := "#bbbbbb"
def colGray4 : String := "#eeeeee"
def colCyan : String := "#005577"
def colBorder : String := "#ff1493"

def normColors : String × String × String := (colGray3, colGray1, colGray2)
def selColors : String × String × String := (colGray4, colCyan, colBorder)

def fileManager : String := "thunar"
def ksnip : String := "ksnip"

def scratchpads : Array Scratchpad := #[
  { name := fileManager, cmd := #[fileManager] },
  { name := "ghostty", cmd := #["ghostty", "--initial-command=tmux new -A -s floaty", "--x11-instance-name=floatyghostty"] },
  { name := "ksnip", cmd := #["ksnip"] }
]

def stickyicon : Array (Int × Int) := #[
  (0, 0), (4, 0), (4, 8), (2, 6), (0, 8), (0, 0)
]
def stickyiconbb : Int × Int := (4, 8)

def tags : Array String := #["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]
def taglayouts : Array LayoutKind := #[
  .monocle, .tile, .tile, .tile, .tile, .tile, .tile, .tile, .tile, .tile
]

def numTags : Nat := tags.size + scratchpads.size
def tagMask : UInt32 := (1 <<< numTags.toUInt32) - 1
def spTag (i : Nat) : UInt32 := (1 <<< tags.size.toUInt32) <<< i.toUInt32
def spTagMask : UInt32 := ((1 <<< scratchpads.size.toUInt32) - 1) <<< tags.size.toUInt32

def screenWidth : Int := 1920
def screenHeight : Int := 1080

def floatx (p : Float) : Int :=
  Util.floatToNonnegInt ((Float.ofInt screenWidth - Float.ofInt screenWidth * p) / 2.0 + 0.5)

def floaty (p : Float) : Int :=
  Util.floatToNonnegInt ((Float.ofInt screenHeight - Float.ofInt screenHeight * p) / 2.0 + 0.5)

def floatw (p : Float) : Int :=
  screenWidth - floatx p * 2

def floath (p : Float) : Int :=
  screenHeight - floaty p * 2

def rules : Array Rule := #[
  { cls := some "Gimp", instanceName := none, title := none, tags := 0, isFloating := true, monitor := -1, floatX := 50, floatY := 50, floatW := 500, floatH := 500, floatBorderPx := 5 },
  { cls := some "Pavucontrol", instanceName := none, title := none, tags := 0, isFloating := true, monitor := -1, floatX := 50, floatY := 50, floatW := 500, floatH := 300, floatBorderPx := 3 },
  { cls := some "copyq", instanceName := none, title := none, tags := 0, isFloating := true, monitor := -1, floatX := floatx 0.5, floatY := floaty 0.5, floatW := floatw 0.5, floatH := floath 0.5, floatBorderPx := 3 },
  { cls := some "ksnip", instanceName := none, title := none, tags := 0, isFloating := true, monitor := -1, floatX := floatx 0.5, floatY := floaty 0.5, floatW := floatw 0.5, floatH := floath 0.5, floatBorderPx := 3 },
  { cls := some "Thunar", instanceName := none, title := none, tags := 0, isFloating := true, monitor := -1, floatX := 192, floatY := 108, floatW := 1536, floatH := 864, floatBorderPx := 3 },
  { cls := none, instanceName := some fileManager, title := none, tags := spTag 0, isFloating := true, monitor := -1, floatX := 192, floatY := 108, floatW := 1536, floatH := 864, floatBorderPx := 3 },
  { cls := none, instanceName := some "floatyghostty", title := none, tags := spTag 1, isFloating := true, monitor := -1, floatX := 192, floatY := 108, floatW := 1536, floatH := 864, floatBorderPx := 3 },
  { cls := some "firefox", instanceName := none, title := none, tags := (1 : UInt32) <<< 0, isFloating := false, monitor := -1, floatX := 50, floatY := 50, floatW := 500, floatH := 300, floatBorderPx := 3 },
  { cls := some "jetbrains-idea-ce", instanceName := none, title := none, tags := (1 : UInt32) <<< 0, isFloating := false, monitor := -1, floatX := 50, floatY := 50, floatW := 500, floatH := 300, floatBorderPx := 3 },
  { cls := some "jetbrains-toolbox", instanceName := none, title := none, tags := (2 : UInt32) <<< 0, isFloating := false, monitor := -1, floatX := 50, floatY := 50, floatW := 500, floatH := 300, floatBorderPx := 3 },
  { cls := some "jetbrains-rider", instanceName := none, title := none, tags := (2 : UInt32) <<< 0, isFloating := false, monitor := -1, floatX := 50, floatY := 50, floatW := 500, floatH := 300, floatBorderPx := 3 },
  { cls := some "Google-chrome", instanceName := none, title := none, tags := (1 : UInt32) <<< 0, isFloating := false, monitor := -1, floatX := 50, floatY := 50, floatW := 500, floatH := 300, floatBorderPx := 3 },
  { cls := some "thunderbird", instanceName := none, title := none, tags := (1 : UInt32) <<< 9, isFloating := false, monitor := -1, floatX := 50, floatY := 50, floatW := 500, floatH := 300, floatBorderPx := 3 }
]

def mfact : Float := 0.55
def nmaster : Int := 1
def resizehints : Bool := true
def lockfullscreen : Bool := true
def refreshrate : UInt64 := 120

def modkey : UInt32 := X11.Mod4Mask

private def tagKeys (key : X11.KeySym) (tagIdx : Nat) : Array KeyBind :=
  let mask := (1 : UInt32) <<< tagIdx.toUInt32
  #[
    { mod := modkey, keysym := key, action := .view mask },
    { mod := modkey ||| X11.ControlMask, keysym := key, action := .toggleView mask },
    { mod := modkey ||| X11.ShiftMask, keysym := key, action := .tag mask },
    { mod := modkey ||| X11.ControlMask ||| X11.ShiftMask, keysym := key, action := .toggleTag mask }
  ]

def dmenuCmd (monNum : Int) : Array String := #[
  "dmenu_run", "-m", toString monNum, "-fn", dmenufont,
  "-nb", colGray1, "-nf", colGray3, "-sb", colCyan, "-sf", colGray4
]

def rofirun : Array String := #["rofi", "-matching", "fuzzy", "-show", "run"]
def rofidrun : Array String := #["rofi", "-matching", "fuzzy", "-show", "drun"]
def termcmd : Array String := #["ghosttmux"]

def volumeup : Array String := #["volume", "up"]
def volumedown : Array String := #["volume", "down"]
def mutetoggle : Array String := #["volume", "toggle"]

def brightnessup : Array String := #["brightness", "up"]
def brightnessdown : Array String := #["brightness", "down"]
def copyqcmd : Array String := #["copyq", "toggle"]
def ocr : Array String := #["ocr-to-clipboard"]
def screenshot : Array String := #["flameshot", "gui"]
def emoji : Array String := #["rofimoji", "--max-recent", "3"]

def keys : Array KeyBind := #[
  { mod := 0, keysym := X11.XF86XK_AudioMute, action := .spawn mutetoggle },
  { mod := 0, keysym := X11.XF86XK_AudioLowerVolume, action := .spawn volumedown },
  { mod := 0, keysym := X11.XF86XK_AudioRaiseVolume, action := .spawn volumeup },
  { mod := 0, keysym := X11.XF86XK_MonBrightnessDown, action := .spawn brightnessdown },
  { mod := 0, keysym := X11.XF86XK_MonBrightnessUp, action := .spawn brightnessup },

  { mod := modkey, keysym := X11.XK_p, action := .spawn rofirun },
  { mod := modkey ||| X11.ShiftMask, keysym := X11.XK_p, action := .spawn rofidrun },
  { mod := modkey, keysym := X11.XK_e, action := .toggleScratch 0 },
  { mod := modkey, keysym := X11.XK_backslash, action := .toggleScratch 1 },
  { mod := modkey, keysym := X11.XK_r, action := .toggleScratch 1 },
  { mod := modkey ||| X11.ShiftMask, keysym := X11.XK_s, action := .toggleScratch 2 },
  { mod := modkey ||| X11.ShiftMask, keysym := X11.XK_Return, action := .spawn termcmd },
  { mod := modkey, keysym := X11.XK_v, action := .spawn copyqcmd },
  { mod := modkey ||| X11.ShiftMask, keysym := X11.XK_Print, action := .spawn ocr },
  { mod := modkey, keysym := X11.XK_period, action := .spawn emoji },
  { mod := 0, keysym := X11.XK_Print, action := .spawn screenshot },

  { mod := modkey, keysym := X11.XK_j, action := .focusStack 1 },
  { mod := modkey, keysym := X11.XK_k, action := .focusStack (-1) },
  { mod := modkey, keysym := X11.XK_a, action := .focusStack 1 },
  { mod := modkey, keysym := X11.XK_d, action := .focusStack (-1) },
  { mod := modkey ||| X11.ShiftMask, keysym := X11.XK_i, action := .incNmaster (-1) },
  { mod := modkey, keysym := X11.XK_h, action := .setMfact (-0.05) },
  { mod := modkey, keysym := X11.XK_l, action := .setMfact 0.05 },
  { mod := modkey, keysym := X11.XK_Return, action := .zoom },
  { mod := modkey, keysym := X11.XK_Tab, action := .view 0 },
  { mod := modkey, keysym := X11.XK_Escape, action := .focusStack 1 },
  { mod := modkey ||| X11.ShiftMask, keysym := X11.XK_q, action := .killClient },
  { mod := modkey, keysym := X11.XK_t, action := .setLayout (some .tile) },
  { mod := modkey, keysym := X11.XK_m, action := .setLayout (some .monocle) },
  { mod := modkey, keysym := X11.XK_s, action := .spawn screenshot },
  { mod := modkey, keysym := X11.XK_f, action := .toggleBar },
  { mod := modkey ||| X11.ShiftMask, keysym := X11.XK_space, action := .toggleFloating },
  { mod := modkey, keysym := X11.XK_0, action := .view 0xFFFFFFFF },
  { mod := modkey ||| X11.ShiftMask, keysym := X11.XK_0, action := .tag 0xFFFFFFFF },
  { mod := modkey, keysym := X11.XK_comma, action := .focusMon (-1) },
  { mod := modkey, keysym := X11.XK_period, action := .focusMon 1 },
  { mod := modkey ||| X11.ShiftMask, keysym := X11.XK_comma, action := .tagMon (-1) },
  { mod := modkey ||| X11.ShiftMask, keysym := X11.XK_period, action := .tagMon 1 }
] ++
  tagKeys X11.XK_grave 0 ++
  tagKeys X11.XK_1 1 ++
  tagKeys X11.XK_2 2 ++
  tagKeys X11.XK_3 3 ++
  tagKeys X11.XK_4 4 ++
  tagKeys X11.XK_5 5 ++
  tagKeys X11.XK_6 6 ++
  tagKeys X11.XK_7 7 ++
  tagKeys X11.XK_8 8 ++
  tagKeys X11.XK_9 9

def buttons : Array ButtonBind := #[
  { click := .tagBar, mask := modkey, button := X11.Button1, action := .tag 0 },
  { click := .tagBar, mask := modkey, button := X11.Button3, action := .toggleTag 0 },
  { click := .winTitle, mask := 0, button := X11.Button2, action := .zoom },
  { click := .statusText, mask := 0, button := X11.Button2, action := .spawn termcmd },
  { click := .clientWin, mask := modkey, button := X11.Button1, action := .moveMouse },
  { click := .clientWin, mask := modkey, button := X11.Button2, action := .toggleFloating },
  { click := .clientWin, mask := modkey, button := X11.Button3, action := .resizeMouse },
  { click := .tagBar, mask := 0, button := X11.Button1, action := .view 0 },
  { click := .tagBar, mask := 0, button := X11.Button3, action := .toggleView 0 }
]

end Dwm.Config
